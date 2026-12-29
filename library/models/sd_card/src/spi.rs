//! `SdCard`: a card in a socket that is wired to an SPI master. Specification chapter 7.
use super::crc::{crc7, crc16};
use super::protocol::{Card, Pace, Reply, STANDARD_SECTORS, status};
use super::store::{SECTOR, Store};
use super::{fat, home, protocol::Answer};
use board::{Ctx, Kind, Ns, Part, PartSpec, PinId, Setting, Severity, SpiTarget};
use kit::electrical::{Consumer, flag, wired};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::Path;

/// 6.6: 2.7 to 3.6 V.
const SUPPLY: [f64; 2] = [2.7, 3.6];
/// Clock limits: 400 kHz until the card is initialized (4.4), then 25 MHz, 50 MHz after the switch to high speed.
const START_HZ: u32 = 400_000;
const FULL_HZ: u32 = 25_000_000;
/// Common figures: the specification only sets limits of 100 and 200 mA.
const IDLE_AMPS: f64 = 0.0005;
const BUSY_AMPS: f64 = 0.06;

/// 7.3.3.2
const START_BLOCK: u8 = 0xFE;
const START_MANY: u8 = 0xFC;
const STOP_MANY: u8 = 0xFD;
/// 7.3.3.1
const ACCEPTED: u8 = 0xE5;
const BAD_CHECKSUM: u8 = 0xEB;
const NOT_WRITTEN: u8 = 0xED;

pub(super) struct SdCard {
    reference: String,
    card: Card,
    /// What went wrong with the image or the folder it should have been filled from.
    trouble: Option<String>,
    source: String,
    files: Option<usize>,
    pins: Option<[PinId; 4]>,
    supply: Consumer,
    supply_pin: Option<PinId>,
    present: bool,
    on: bool,
    check_all: bool,
    frame: [u8; 6],
    have: usize,
    /// Data block on its way in.
    block: Option<Vec<u8>>,
    out: VecDeque<u8>,
    next: u8,
    data: Vec<u8>,
    commands: u64,
}

impl SdCard {
    pub fn new(spec: &PartSpec) -> Self {
        let path = |key: &str| Some(spec.param_str(key, "")).filter(|path| !path.is_empty()).map(|path| home(Path::new(path)));
        let standard = spec.params.get("sdsc").and_then(Value::as_bool).unwrap_or(false);
        let sectors = (spec.param_f64("size_mb", if standard { 1024.0 } else { 8192.0 }).max(1.0) * 2048.0) as u64;
        let sectors = if standard { sectors.min(STANDARD_SECTORS) } else { sectors };
        let (mut trouble, mut files, mut source) = (None, None, "blank".to_owned());
        let mut store = match path("image").map(|file| (Store::open(&file, sectors), file)) {
            Some((Ok(store), file)) => {
                source = file.display().to_string();
                store
            }
            Some((Err(why), _)) => {
                trouble = Some(why);
                Store::blank(sectors)
            }
            None => Store::blank(sectors),
        };
        if let Some(folder) = path("folder").filter(|_| source == "blank") {
            match fat::from_folder(&mut store, &folder) {
                Ok(count) => (files, source) = (Some(count), folder.display().to_string()),
                Err(why) => trouble = Some(why),
            }
        }
        // cards are sold with a file system; one that is too small for FAT32 stays without
        let formatted = !spec.params.get("blank").and_then(Value::as_bool).unwrap_or(false);
        if source == "blank" && trouble.is_none() && formatted && fat::format(&mut store).is_ok() {
            (files, source) = (Some(0), "formatted, no files".to_owned());
        }
        let time = |key: &str, micros: f64| (spec.param_f64(key, micros).max(0.0) * 1e3) as Ns;
        let pace = Pace {
            start: time("start_us", 100_000.0),
            read: time("read_us", 300.0),
            write: time("write_us", 1_000.0),
            erase: time("erase_us", 20_000.0),
        };
        Self {
            reference: spec.reference.clone(),
            card: Card::new(store, !standard, spec.param_f64("serial", 20_261_227.0) as u32, pace),
            trouble,
            source,
            files,
            pins: None,
            supply: Consumer::default(),
            supply_pin: None,
            present: spec.params.get("connected").and_then(Value::as_bool).unwrap_or(true),
            on: false,
            check_all: false,
            frame: [0; 6],
            have: 0,
            block: None,
            out: VecDeque::new(),
            next: 0xFF,
            data: Vec::new(),
            commands: 0,
        }
    }

    fn alive(&self) -> bool {
        self.on && self.present
    }

    fn forget(&mut self) {
        (self.have, self.block, self.next, self.check_all) = (0, None, 0xFF, false);
        self.out.clear();
    }

    /// R1, figure 7-9.
    fn r1(&self, bits: u32) -> u8 {
        let flags = [
            (self.card.is_idle(), 0),
            (bits & status::ERASE_RESET != 0, 1),
            (bits & status::ILLEGAL != 0, 2),
            (bits & status::CRC != 0, 3),
            (bits & status::ERASE_SEQUENCE != 0, 4),
            (bits & status::ADDRESS_ERROR != 0, 5),
            (bits & (status::OUT_OF_RANGE | status::BLOCK_LENGTH) != 0, 6),
        ];
        flags.iter().filter(|(on, _)| *on).fold(0, |byte, (_, bit)| byte | 1 << bit)
    }
    /// The second byte of R2, figure 7-10. The errors are those of the table before, in another order.
    fn r2(bits: u32) -> u8 {
        let flags = [(status::ECC_FAILED, 4), (status::ERASE_PARAM, 6), (status::OUT_OF_RANGE, 7)];
        flags.iter().filter(|(flag, _)| bits & flag != 0).fold(0, |byte, (_, bit)| byte | 1 << bit)
    }

    fn respond(&mut self, index: u8, answer: Answer) {
        // the answer comes one to eight bytes later. After CMD12 the card first finishes the byte it is at (7.3.1.3)
        let stuff = self.out.pop_front().filter(|_| index == 12);
        self.out.clear();
        self.out.extend(stuff);
        self.out.extend([0xFF, self.r1(answer.status)]);
        match answer.reply {
            Reply::Ocr(value) | Reply::Condition(value) => self.out.extend(value.to_be_bytes()),
            _ if index == 13 => self.out.push_back(Self::r2(answer.status)),
            _ => {}
        }
    }

    fn command(&mut self, ctx: &mut Ctx) {
        let [first, a, b, c, d, sum] = self.frame;
        let (index, argument) = (first & 0x3F, u32::from_be_bytes([a, b, c, d]));
        let good = crc7(&self.frame[..5]) == sum | 1;
        let name = &self.reference;
        let now = ctx.now();
        self.commands += 1;
        if !self.card.is_spi() {
            // it wakes up in native mode, where every command needs its checksum; CMD0 with CS low switches over (7.2.1)
            if index == 0 && good {
                self.card.enter_spi();
                self.out.extend([0xFF, 0x01]);
                return;
            }
            ctx.report(Severity::Warning, Kind::Silent, &[name], || {
                if index == 0 {
                    format!("{name} got its first CMD0 with checksum {sum:02X}, but only takes it with 95: it does not answer")
                } else {
                    format!("{name} got CMD{index} before it was reset with CMD0. It is still in native mode and does not answer")
                }
            });
            return;
        }
        if !good && (self.check_all || index == 8) {
            ctx.report(Severity::Warning, Kind::Signal, &[name, "its checksum"], || {
                format!("CMD{index} for {name} arrived with a wrong checksum ({sum:02X}): it is not carried out")
            });
            let answer = self.card.bad_checksum(now);
            self.respond(index, answer);
            return;
        }
        if self.card.is_busy(now) && index != 0 {
            ctx.report(Severity::Warning, Kind::Signal, &[name, "its work"], || {
                format!("CMD{index} came while {name} was still writing, so it is lost")
            });
            return;
        }
        let app = self.card.expects_app_command();
        let answer = self.card.command(now, index, argument);
        if index == 59 {
            self.check_all = argument & 1 == 1;
        }
        if app && index == 41 && self.card.waits_for_better_host() {
            ctx.report(Severity::Warning, Kind::Silent, &[name, "its start-up"], || {
                format!("{name} is a high capacity card and waits for a start-up sequence that the driver does not send")
            });
        }
        if answer.status & status::OUT_OF_RANGE != 0 && matches!(index, 17 | 18 | 24 | 25 | 32 | 33) {
            let (last, blocks) = (self.card.store.sectors() - 1, self.card.high_capacity());
            ctx.report(Severity::Warning, Kind::Signal, &[name, "its address"], || {
                let hint = if blocks { ". It counts in blocks, not in bytes" } else { "" };
                format!("CMD{index} asks {name} for address {argument}, past its last block {last}{hint}")
            });
        }
        self.respond(index, answer);
    }

    /// A byte from the master.
    fn take(&mut self, ctx: &mut Ctx, byte: u8) {
        if let Some(block) = &mut self.block {
            block.push(byte);
            if block.len() == SECTOR + 2 {
                self.block_done(ctx);
            }
            return;
        }
        if self.have > 0 {
            self.frame[self.have] = byte;
            self.have += 1;
            if self.have == 6 {
                self.have = 0;
                self.command(ctx);
            }
            return;
        }
        if self.card.is_receiving() && !self.card.is_busy(ctx.now()) {
            let many = self.card.receives_many();
            match byte {
                START_BLOCK if !many => self.block = Some(Vec::with_capacity(SECTOR + 2)),
                START_MANY if many => self.block = Some(Vec::with_capacity(SECTOR + 2)),
                STOP_MANY if many => {
                    self.card.stop_receiving(ctx.now());
                    self.out.push_back(0xFF); // one byte until busy shows
                }
                _ => {}
            }
        }
        if byte & 0xC0 == 0x40 && self.block.is_none() {
            self.frame[0] = byte;
            self.have = 1;
        }
    }

    fn block_done(&mut self, ctx: &mut Ctx) {
        let Some(block) = self.block.take() else { return };
        let (data, sum) = block.split_at(SECTOR);
        if self.check_all && crc16(data).to_be_bytes() != sum {
            let name = &self.reference;
            ctx.report(Severity::Warning, Kind::Signal, &[name, "its data"], || {
                format!("a data block for {name} arrived with a wrong checksum: it is not written")
            });
            self.out.push_back(BAD_CHECKSUM);
            self.card.refuse_block();
            return;
        }
        let Ok(data) = <&[u8; SECTOR]>::try_from(data) else { return };
        let written = self.card.take_block(ctx.now(), data);
        self.out.push_back(if written { ACCEPTED } else { NOT_WRITTEN });
    }

    /// The byte that goes out during the next eight clocks.
    fn prepare(&mut self, now: Ns) -> u8 {
        if let Some(byte) = self.out.pop_front() {
            return byte;
        }
        if !self.card.is_spi() {
            return 0xFF;
        }
        if self.card.is_busy(now) {
            return 0x00;
        }
        if self.block.is_some() || !self.card.is_sending() {
            return 0xFF;
        }
        match self.card.next_block(now, &mut self.data) {
            None => return 0xFF,
            // figure 7-13: the error bits of R2, in the lower half
            Some(Err(status::OUT_OF_RANGE)) => return 0x08,
            Some(Err(status::ECC_FAILED)) => return 0x04,
            Some(Err(_)) => return 0x01,
            Some(Ok(())) => {}
        }
        self.out.extend(&self.data);
        self.out.extend(crc16(&self.data).to_be_bytes());
        START_BLOCK
    }
}

impl Part for SdCard {
    fn start(&mut self, ctx: &mut Ctx) {
        let name = &self.reference;
        if let Some(why) = &self.trouble {
            ctx.report(Severity::Error, Kind::Program, &[name], || format!("{name} is blank: {why}"));
        }
        let (Some(supply), Some(ground)) = (wired(ctx, "VDD"), wired(ctx, "GND")) else { return };
        ctx.require_power(supply, ground, SUPPLY[0], SUPPLY[1] + 0.05);
        ctx.limit_volts(supply, -0.3, 4.0);
        (self.supply_pin, self.supply) = (Some(supply), Consumer::new(Some(supply)));
        if let [Some(select), Some(clock), Some(input), Some(output)] =
            ["DAT3", "CLK", "CMD", "DAT0"].map(|role| ctx.soldered_pin(role))
        {
            self.pins = Some([select, clock, input, output]);
        }
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.on = on;
        self.forget();
        self.supply.forget();
        self.card.power_on();
        if !on || !self.present {
            return;
        }
        let volts = self.supply_pin.and_then(|pin| ctx.volts(pin)).unwrap_or(3.3);
        ctx.set_io(volts, 0.25 * volts, 0.625 * volts); // table 6-3
        for pin in self.pins.into_iter().flatten() {
            ctx.limit_volts(pin, -0.3, volts + 0.3);
        }
        if let Some([select, ..]) = self.pins {
            ctx.drive(select, volts, 50e3); // pull-up for card detection, 6.2
        }
        self.supply.set(ctx, IDLE_AMPS);
    }
    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        self.pins.is_some().then_some(self as &mut dyn SpiTarget)
    }
    fn describe(&self) -> Value {
        json!({
            "connected": self.present, "contents": self.source, "files": self.files,
            "size_mb": self.card.store.sectors() / 2048, "high_capacity": self.card.high_capacity(),
            "mode": if self.card.is_spi() { "spi" } else { "native" }, "state": format!("{:?}", self.card.state()).to_lowercase(),
            "blocks_read": self.card.reads, "blocks_written": self.card.writes, "commands": self.commands,
            "leaves_out": "the 74 clocks before CMD0, write protection, locking, CPRM, wear. MISO is released at once when CS \
                           rises; some real cards need another clock for that",
        })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::switch("connected", "In the socket"), Setting::text("save", "Save its contents to a file")]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "connected" => {
                let present = flag(key, value)?;
                if present != self.present {
                    self.present = present;
                    let on = self.on;
                    if let Some([select, ..]) = self.pins {
                        ctx.release(select);
                    }
                    self.supply.set(ctx, 0.0);
                    self.on_power(ctx, on);
                }
                Ok(())
            }
            "save" => {
                let path = value.as_str().filter(|path| !path.is_empty()).ok_or("save needs the name of a file")?;
                self.card.store.save(&home(Path::new(path)))
            }
            _ => Err(format!("no setting named {key}")),
        }
    }
}

impl SpiTarget for SdCard {
    fn pins(&self) -> [PinId; 4] {
        self.pins.unwrap_or([PinId(u32::MAX); 4])
    }
    fn max_hz(&self) -> u32 {
        match (self.card.is_idle(), self.card.high_speed()) {
            (true, _) => START_HZ,
            (false, false) => FULL_HZ,
            (false, true) => 2 * FULL_HZ,
        }
    }
    fn supports_mode(&self, mode: u8) -> bool {
        matches!(mode, 0 | 3)
    }
    fn select(&mut self, ctx: &mut Ctx, selected: bool) {
        self.have = 0;
        if selected {
            self.next = if self.alive() { self.prepare(ctx.now()) } else { 0xFF };
            return;
        }
        self.block = None;
        // what is left of an answer or a block is gone; a series of blocks goes on until CMD12
        self.out.clear();
        if !self.card.sends_many() {
            self.card.stop_sending();
        }
        self.supply.set(ctx, if self.alive() { IDLE_AMPS } else { 0.0 });
    }
    fn exchange(&mut self, ctx: &mut Ctx, mosi: u8) -> u8 {
        if !self.alive() {
            return 0xFF;
        }
        let out = self.next;
        self.take(ctx, mosi);
        let now = ctx.now();
        self.next = self.prepare(now);
        if self.card.is_busy(now) || self.out.len() > 16 {
            self.supply.set(ctx, BUSY_AMPS);
        }
        out
    }
    fn next_out(&self, _ctx: &Ctx) -> u8 {
        if self.alive() { self.next } else { 0xFF }
    }
}
