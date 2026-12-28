//! The SD card behind an SPI master. The driver here does what a real one does that ran against real cards
//! (`firmware/examples/hwtest/hwtest.py` of the Icey board): the same commands, timeouts and file system reader.
#[path = "chips_support.rs"]
mod support;
use parts::card::crc::{crc7, crc16};
use serde_json::{Value, json};
use support::{Bench, MS, part, resistor};

fn socket(params: Value) -> Bench {
    let pins = [
        ("VDD", "VCC"),
        ("GND", "GND"),
        ("CLK", "SCK"),
        ("CMD", "MOSI"),
        ("DAT0", "MISO"),
        ("DAT1", ""),
        ("DAT2", ""),
        ("DAT3", "CS"),
    ];
    let mut card = part("SD1", "SdCard", "", params, &pins);
    card.external = true;
    let mut bench = Bench::new(vec![card, resistor("R1", 10e3, "MISO", "VCC")]);
    (bench.mode, bench.hz) = (0, 400_000);
    bench.drive("VCC", 3.3);
    bench
}

/// The driver.
struct Sd {
    bench: Bench,
    blocks: bool,
    sums: bool,
}
impl Sd {
    fn bytes(&mut self, data: &[u8]) -> Vec<u8> {
        data.iter().map(|byte| self.bench.byte(*byte)).collect()
    }
    fn frame(&self, index: u8, argument: u32) -> Vec<u8> {
        let mut frame = vec![0x40 | index];
        frame.extend(argument.to_be_bytes());
        // most drivers only bother about the two checksums a card always looks at
        frame.push(if self.sums || matches!(index, 0 | 8) { crc7(&frame) } else { 0x01 });
        frame
    }
    /// Leaves the card selected. R1 and what follows it.
    fn command(&mut self, index: u8, argument: u32, extra: usize) -> (Option<u8>, Vec<u8>) {
        self.bench.drive("CS", 0.0);
        let frame = self.frame(index, argument);
        self.bytes(&frame);
        let answer = self.bytes(&vec![0xFF; 8 + extra]);
        match answer.iter().position(|byte| *byte != 0xFF) {
            Some(at) => (Some(answer[at]), answer[at + 1..at + 1 + extra].to_vec()),
            None => (None, vec![]),
        }
    }
    fn end(&mut self) {
        self.bench.drive("CS", 3.3);
        self.bytes(&[0xFF]);
    }
    fn short(&mut self, index: u8, argument: u32, extra: usize) -> (Option<u8>, Vec<u8>) {
        let answer = self.command(index, argument, extra);
        self.end();
        answer
    }
    /// A command that answers with a block of data.
    fn data(&mut self, index: u8, argument: u32, length: usize) -> Option<Vec<u8>> {
        self.bench.drive("CS", 0.0);
        let frame = self.frame(index, argument);
        self.bytes(&frame);
        let mut first = 0xFF;
        for _ in 0..8 {
            first = self.bench.byte(0xFF);
            if first != 0xFF {
                break;
            }
        }
        let block = if first == 0 { self.block(length) } else { None };
        self.end();
        block
    }
    fn block(&mut self, length: usize) -> Option<Vec<u8>> {
        let start = self.bench.fabric.now();
        while self.bench.byte(0xFF) != 0xFE {
            if self.bench.fabric.now() - start > 100 * MS {
                return None;
            }
        }
        let block = self.bytes(&vec![0xFF; length + 2]);
        assert_eq!(crc16(&block[..length]).to_be_bytes(), block[length..], "checksum of the block");
        Some(block[..length].to_vec())
    }
    fn wait(&mut self) {
        let start = self.bench.fabric.now();
        while self.bench.byte(0xFF) != 0xFF {
            assert!(self.bench.fabric.now() - start < 500 * MS, "busy for too long");
        }
    }
    fn init(params: Value) -> Self {
        let mut sd = Self { bench: socket(params), blocks: false, sums: false };
        sd.start();
        sd
    }
    fn start(&mut self) {
        self.bench.hz = 400_000;
        self.bytes(&[0xFF; 10]);
        assert_eq!(self.short(0, 0, 0).0, Some(1));
        assert_eq!(self.short(8, 0x1AA, 4), (Some(1), vec![0, 0, 1, 0xAA]));
        let begin = self.bench.fabric.now();
        loop {
            self.short(55, 0, 0);
            if self.short(41, 0x4000_0000, 0).0 == Some(0) {
                break;
            }
            assert!(self.bench.fabric.now() - begin < 1000 * MS, "a card has to be ready within a second");
        }
        let (_, ocr) = self.short(58, 0, 4);
        assert_eq!(ocr[0] & 0x80, 0x80, "powered up");
        self.blocks = ocr[0] & 0x40 != 0;
        self.bench.hz = 6_000_000;
    }
    fn address(&self, sector: u32) -> u32 {
        if self.blocks { sector } else { sector * 512 }
    }
    fn sector(&mut self, number: u32) -> Vec<u8> {
        self.data(17, self.address(number), 512).unwrap_or_else(|| panic!("sector {number}"))
    }
    /// Returns the data response.
    fn write(&mut self, number: u32, data: &[u8]) -> u8 {
        assert_eq!(self.command(24, self.address(number), 0).0, Some(0));
        let answer = self.send_block(0xFE, data, crc16(data));
        self.wait();
        self.end();
        answer
    }
    fn send_block(&mut self, token: u8, data: &[u8], sum: u16) -> u8 {
        self.bytes(&[0xFF, token]);
        self.bytes(data);
        self.bytes(&sum.to_be_bytes());
        self.bench.byte(0xFF) & 0x1F
    }
}
fn pattern(seed: u8) -> Vec<u8> {
    (0..512u32).map(|n| (n * 7 + u32::from(seed)) as u8 ^ (n >> 5) as u8).collect()
}

#[test]
fn a_driver_brings_it_up_and_reads_its_registers() {
    let mut sd = Sd::init(json!({ "size_mb": 8192, "serial": 0x1234_5678 }));
    assert!(sd.blocks);
    let cid = sd.data(10, 0, 16).expect("CID");
    assert_eq!((&cid[3..8], &cid[9..13], cid[15]), (&b"SIMSD"[..], &[0x12, 0x34, 0x56, 0x78][..], crc7(&cid[..15])));
    let csd = sd.data(9, 0, 16).expect("CSD");
    assert_eq!((csd[0] >> 6, csd[15]), (1, crc7(&csd[..15])));
    let size = u32::from(csd[7] & 0x3F) << 16 | u32::from(csd[8]) << 8 | u32::from(csd[9]);
    assert_eq!(size + 1, 8192 * 2, "units of 512 kB");
    sd.short(55, 0, 0);
    assert_eq!(sd.data(51, 0, 8).expect("SCR")[..2], [0x02, 0x35]);
    sd.short(55, 0, 0);
    assert_eq!(sd.data(13, 0, 64).map(|status| status.len()), Some(64));
    // CMD6: is high speed there, then switch to it
    let status = sd.data(6, 0x00FF_FFF1, 64).expect("switch status");
    assert_eq!((status[13] & 2, status[16] & 0xF), (2, 1));
    assert!(sd.data(6, 0x80FF_FFF1, 64).is_some());
    sd.bench.hz = 50_000_000;
    assert_eq!(sd.sector(0), vec![0; 512]);
    for code in ["card-start", "card-checksum", "card-busy", "card-address", "spi-too-fast"] {
        assert!(!sd.bench.found(code), "{code}: {:?}", sd.bench.fabric.findings());
    }
}

#[test]
fn blocks_go_in_and_come_out() {
    for params in [json!({ "size_mb": 4096 }), json!({ "sdsc": true, "size_mb": 512 })] {
        let mut sd = Sd::init(params);
        assert_eq!(sd.write(700, &pattern(1)), 0x05);
        assert_eq!(sd.write(701, &pattern(2)), 0x05);
        assert_eq!((sd.sector(700), sd.sector(701), sd.sector(702)), (pattern(1), pattern(2), vec![0; 512]));
        // several at once, both ways
        sd.short(55, 0, 0);
        sd.short(23, 3, 0);
        let address = sd.address(9000);
        assert_eq!(sd.command(25, address, 0).0, Some(0));
        for seed in 10..13 {
            assert_eq!(sd.send_block(0xFC, &pattern(seed), 0), 0x05, "checksums are off");
            sd.wait();
        }
        sd.bytes(&[0xFD, 0xFF]);
        sd.wait();
        sd.end();
        sd.short(55, 0, 0);
        assert_eq!(sd.data(22, 0, 4), Some(vec![0, 0, 0, 3]), "well written blocks");
        assert_eq!(sd.command(18, address, 0).0, Some(0));
        sd.end();
        // CMD18 stays on until CMD12, also with CS high in between
        assert_eq!(sd.short(17, address, 0).0, Some(0x04), "illegal while the blocks still come");
        sd.bench.drive("CS", 0.0);
        let frame = sd.frame(12, 0);
        sd.bytes(&frame);
        let answer = sd.bytes(&[0xFF; 8]);
        assert_eq!(answer[1..].iter().find(|byte| **byte != 0xFF), Some(&0), "{answer:?}");
        sd.end();
        assert_eq!(sd.sector(9002), pattern(12));
        // erase
        for (index, sector) in [(32, 9000), (33, 9001)] {
            let address = sd.address(sector);
            assert_eq!(sd.short(index, address, 0).0, Some(0));
        }
        assert_eq!(sd.command(38, 0, 0).0, Some(0));
        assert_eq!(sd.bench.byte(0xFF), 0, "busy");
        sd.wait();
        sd.end();
        assert_eq!((sd.sector(9001), sd.sector(9002)), (vec![0; 512], pattern(12)));
    }
}

#[test]
fn a_stream_of_blocks() {
    let mut sd = Sd::init(json!({ "size_mb": 4096 }));
    for number in 0..4 {
        sd.write(50 + number, &pattern(number as u8));
    }
    // exactly one byte at a time, as a driver with a polling loop does
    sd.bench.drive("CS", 0.0);
    let frame = sd.frame(18, 50);
    sd.bytes(&frame);
    while sd.bench.byte(0xFF) != 0 {}
    for seed in 0..4 {
        assert_eq!(sd.block(512), Some(pattern(seed)), "block {seed}");
    }
    let frame = sd.frame(12, 0);
    sd.bytes(&frame);
    sd.bench.byte(0xFF); // the stuff byte
    let answer = sd.bytes(&[0xFF; 8]);
    assert_eq!(answer.iter().find(|byte| **byte != 0xFF), Some(&0));
    sd.wait();
    sd.end();
    assert_eq!(sd.short(13, 0, 1), (Some(0), vec![0]));
}

#[test]
fn part_of_a_block_on_a_small_card() {
    let mut sd = Sd::init(json!({ "sdsc": true, "size_mb": 64 }));
    assert!(!sd.blocks);
    let csd = sd.data(9, 0, 16).expect("CSD");
    // capacity after version 1.0 of the register, as hwtest.py works it out
    let size = u64::from(csd[6] & 3) << 10 | u64::from(csd[7]) << 2 | u64::from(csd[8]) >> 6;
    let factor = 1u64 << ((u64::from(csd[9] & 3) << 1 | u64::from(csd[10]) >> 7) + 2);
    assert_eq!((csd[0] >> 6, ((size + 1) * factor) << (csd[5] & 15)), (0, 64 << 20));
    sd.write(3, &pattern(9));
    assert_eq!(sd.short(16, 16, 0).0, Some(0));
    assert_eq!(sd.data(17, 3 * 512 + 32, 16), Some(pattern(9)[32..48].to_vec()));
    assert_eq!(sd.short(17, 3 * 512 + 500, 0).0, Some(0x20), "address error: it would cross the end of the sector");
    assert_eq!(sd.short(16, 513, 0).0, Some(0x40), "parameter error");
}

#[test]
fn checksums_count_once_they_are_switched_on() {
    let mut sd = Sd::init(json!({ "size_mb": 4096 }));
    sd.sums = true;
    assert_eq!(sd.short(59, 1, 0).0, Some(0));
    assert_eq!(sd.write(5, &pattern(3)), 0x05);
    assert_eq!(sd.command(24, 6, 0).0, Some(0));
    assert_eq!(sd.send_block(0xFE, &pattern(4), crc16(&pattern(4)) ^ 1), 0x0B, "rejected");
    sd.end();
    sd.sums = false;
    assert_eq!(sd.short(17, 5, 0).0, Some(0x08), "communication checksum error");
    assert!(sd.bench.found("card-checksum"));
    sd.sums = true;
    assert_eq!((sd.sector(5), sd.sector(6)), (pattern(3), vec![0; 512]));
    assert_eq!(sd.short(59, 0, 0).0, Some(0));
}

#[test]
fn drivers_that_do_it_wrong() {
    // nobody reset it into SPI mode
    let mut sd = Sd { bench: socket(json!({ "size_mb": 4096 })), blocks: true, sums: false };
    assert_eq!(sd.short(17, 0, 0).0, None);
    assert!(sd.bench.found("card-start"));
    // a driver from the days before SDHC never gets an initialized card
    assert_eq!(sd.short(0, 0, 0).0, Some(1));
    for _ in 0..50 {
        sd.short(55, 0, 0);
        assert_eq!(sd.short(41, 0, 0).0, Some(1));
        sd.bench.wait(20 * MS);
    }
    assert!(sd.bench.found("card-high-capacity"));
    // commands before initialization, and unknown ones
    assert_eq!(sd.short(17, 0, 0).0, Some(0x05), "idle, illegal");
    assert_eq!(sd.short(1, 0x4000_0000, 0).0, Some(0x05), "CMD1 tells it from an MMC");

    let mut sd = Sd::init(json!({ "size_mb": 4096 }));
    assert_eq!(sd.short(60, 0, 0).0, Some(0x04));
    // bytes instead of blocks
    assert_eq!(sd.short(17, 100_000 * 512, 0).0, Some(0x40));
    assert!(sd.bench.found("card-address"));
    // not waiting while it writes
    assert_eq!(sd.command(24, 1, 0).0, Some(0));
    sd.send_block(0xFE, &pattern(1), 0);
    sd.end();
    // the busy signal looks like an answer to a driver that does not wait, but no data follow
    assert_eq!(sd.data(17, 1, 512), None);
    assert!(sd.bench.found("card-busy"));
    sd.bench.wait(5 * MS);
    assert_eq!(sd.sector(1), pattern(1));
    // too fast before it is ready
    sd.bench.fabric.set("SD1", "connected", &json!(false)).expect("setting");
    assert_eq!(sd.short(0, 0, 0).0, None, "no card");
    sd.bench.fabric.set("SD1", "connected", &json!(true)).expect("setting");
    sd.start();
    assert_eq!(sd.sector(1), pattern(1), "pulling the card out does not wipe it");
}

/// The FAT32 reader of hwtest.py.
struct Fat32 {
    per_cluster: u32,
    table: u32,
    data: u32,
    root: u32,
}
fn word(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}
fn half(data: &[u8], at: usize) -> u32 {
    u32::from(data[at]) | u32::from(data[at + 1]) << 8
}
impl Fat32 {
    fn open(sd: &mut Sd) -> Self {
        let mbr = sd.sector(0);
        assert_eq!((mbr[450], &mbr[510..]), (0x0C, &[0x55, 0xAA][..]));
        let part = word(&mbr, 454);
        let boot = sd.sector(part);
        assert_eq!(&boot[82..90], b"FAT32   ");
        let table = part + half(&boot, 14);
        Self {
            per_cluster: u32::from(boot[13]),
            table,
            data: table + u32::from(boot[16]) * word(&boot, 36),
            root: word(&boot, 44),
        }
    }
    fn chain(&self, sd: &mut Sd, mut cluster: u32) -> Vec<u8> {
        let mut data = Vec::new();
        while (2..0x0FFF_FFF8).contains(&cluster) {
            for sector in 0..self.per_cluster {
                data.extend(sd.sector(self.data + (cluster - 2) * self.per_cluster + sector));
            }
            cluster = word(&sd.sector(self.table + cluster / 128), cluster as usize % 128 * 4) & 0x0FFF_FFFF;
        }
        data
    }
    fn list(&self, sd: &mut Sd, cluster: u32) -> Vec<(String, bool, u32, u32)> {
        let (mut found, mut long) = (Vec::new(), Vec::<(u8, Vec<u16>)>::new());
        for entry in self.chain(sd, cluster).chunks(32) {
            match (entry[0], entry[11]) {
                (0, _) => break,
                (_, 0x0F) => {
                    let letters = [&entry[1..11], &entry[14..26], &entry[28..32]].concat();
                    long.push((entry[0] & 0x1F, letters.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()));
                }
                (_, kind) if kind & 0x08 != 0 => long.clear(),
                (_, kind) => {
                    long.sort_by_key(|(order, _)| *order);
                    let letters: Vec<u16> =
                        long.drain(..).flat_map(|(_, letters)| letters).take_while(|c| *c != 0 && *c != 0xFFFF).collect();
                    let plain = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim_end().to_string();
                    let short = [plain(&entry[..8]), plain(&entry[8..11])];
                    let short = if short[1].is_empty() { short[0].clone() } else { short.join(".") };
                    let name = if letters.is_empty() { short } else { String::from_utf16_lossy(&letters) };
                    found.push((name, kind & 0x10 != 0, half(entry, 20) << 16 | half(entry, 26), word(entry, 28)));
                }
            }
        }
        found
    }
}

#[test]
fn a_folder_becomes_a_card() {
    let folder = std::env::temp_dir().join(format!("boardsim-card-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("patterns")).expect("folder");
    std::fs::write(folder.join("HELLO.TXT"), "Hello from the card").expect("file");
    let long: Vec<u8> = (0..70_000u32).map(|n| (n.wrapping_mul(n) >> 3) as u8).collect();
    std::fs::write(folder.join("patterns/Gosper glider gun.rle"), &long).expect("file");
    let mut sd = Sd::init(json!({ "folder": folder.display().to_string(), "size_mb": 4096 }));
    assert_eq!(sd.bench.state("SD1")["files"], json!(2));
    let fat = Fat32::open(&mut sd);
    let root = fat.list(&mut sd, fat.root);
    let names: Vec<&str> = root.iter().map(|(name, ..)| name.as_str()).collect();
    assert_eq!(names, ["HELLO.TXT", "patterns"]);
    let hello = fat.chain(&mut sd, root[0].2);
    assert_eq!(&hello[..root[0].3 as usize], b"Hello from the card");
    let inside = fat.list(&mut sd, root[1].2);
    let gun = inside.iter().find(|(name, ..)| name == "Gosper glider gun.rle").expect("long name");
    assert_eq!(fat.chain(&mut sd, gun.2)[..gun.3 as usize], long[..]);

    // what the firmware writes is saved when asked, and only then
    let image = folder.join("card.img");
    sd.write(123, &pattern(77));
    assert!(!image.exists());
    sd.bench.fabric.set("SD1", "save", &json!(image.display().to_string())).expect("saves");
    let mut again = Sd::init(json!({ "image": image.display().to_string() }));
    assert_eq!(again.sector(123), pattern(77));
    let fat = Fat32::open(&mut again);
    assert_eq!(fat.list(&mut again, fat.root).len(), 2);
    // the image file is left alone, also when the card came from it
    again.write(123, &pattern(78));
    drop(again);
    let mut third = Sd::init(json!({ "image": image.display().to_string() }));
    assert_eq!(third.sector(123), pattern(77));
    third.write(123, &pattern(79));
    third.bench.fabric.set("SD1", "save", &json!(image.display().to_string())).expect("saves over its own source");
    assert_eq!(third.sector(9000), Sd::init(json!({ "image": image.display().to_string() })).sector(9000));
    std::fs::remove_dir_all(&folder).expect("clean up");

    let missing = Sd::init(json!({ "folder": "/nowhere/at/all" }));
    assert!(missing.bench.found("card-contents"));
}
