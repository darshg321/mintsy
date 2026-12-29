//! An MT29F1G01 as the driver of the Dhara library uses it, against the numbers of its data sheet.
#![allow(clippy::unwrap_used)]
use testbench::{Bench, MS, register, spi};

struct Nand(Bench);

impl Nand {
    fn new() -> Self {
        register(&spi_nand::MODULE);
        Self(spi("MT29F1G01ABAFDWB", &[("VDD", "+3V3"), ("SCK", "SCK"), ("SDI", "MOSI"), ("WP", "+3V3"), ("HOLD", "+3V3")]))
    }
    fn send(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.0.transfer(bytes)
    }
    fn feature(&mut self, address: u8) -> u8 {
        self.send(&[0x0F, address, 0])[2]
    }
    fn row(code: u8, page: u32) -> [u8; 4] {
        (u32::from(code) << 24 | page).to_be_bytes()
    }
    fn done(&mut self) -> u8 {
        for _ in 0..100 {
            let status = self.feature(0xC0);
            if status & 1 == 0 {
                return status;
            }
            self.0.wait(MS / 10);
        }
        panic!("busy for ever");
    }
    fn unlock(&mut self) {
        self.send(&[0x1F, 0xA0, 0]);
    }
    fn write(&mut self, page: u32, column: u16, data: &[u8]) -> u8 {
        self.send(&[0x06]);
        self.send(&[&[0x02], &column.to_be_bytes()[..], data].concat());
        self.send(&Self::row(0x10, page));
        assert_eq!(self.feature(0xC0) & 1, 1, "it takes its time");
        self.done()
    }
    fn read(&mut self, page: u32, column: u16, count: usize) -> Vec<u8> {
        self.send(&Self::row(0x13, page));
        self.done();
        let bytes = [&[0x03], &column.to_be_bytes()[..], &vec![0; count + 1]].concat();
        self.send(&bytes)[4..].to_vec()
    }
    fn erase(&mut self, page: u32) -> u8 {
        self.send(&[0x06]);
        self.send(&Self::row(0xD8, page));
        self.done()
    }
}

#[test]
fn identity_and_parameters() {
    let mut nand = Nand::new();
    assert_eq!(nand.send(&[0x9F, 0, 0, 0])[2..], [0x2C, 0x14]); // table 3
    assert_eq!([nand.feature(0xA0), nand.feature(0xB0)], [0x7C, 0x10]); // locked, with error correction
    nand.send(&[0x1F, 0xB0, 0x50]);
    let page = nand.read(1, 0, 768);
    assert_eq!((&page[..4], &page[44..60]), (&b"ONFI"[..], &b"MT29F1G01ABAFDWB"[..]));
    // table 4: 2048 and 128 bytes, 64 pages, 1024 blocks
    assert_eq!((&page[80..86], &page[92..100]), (&[0, 8, 0, 0, 0x80, 0][..], &[0x40, 0, 0, 0, 0, 4, 0, 0][..]));
    assert_eq!(page[..256], page[512..], "three copies");
    let number = nand.read(0, 0, 32);
    assert!((0..16).all(|at| number[at] == !number[at + 16]), "{number:02X?}");
}

#[test]
fn pages_are_written_and_blocks_erased() {
    let mut nand = Nand::new();
    // table 6: everything is locked after power-on, and table 8: the attempt fails, with the write enable still set
    assert_eq!(nand.write(65, 0, b"no"), 0x0A);
    nand.unlock();
    assert_eq!(nand.write(65, 3, b"hello"), 0x00);
    assert_eq!(nand.read(65, 0, 10), b"\xFF\xFF\xFFhello\xFF\xFF");
    assert_eq!(nand.read(66, 0, 4), [0xFF; 4]);
    // the last of the 2176 bytes, and nothing behind it
    nand.write(66, 2175, &[0xA5, 0x5A]);
    assert_eq!(nand.read(66, 2174, 3), [0xFF, 0xA5, 0xFF]);
    // bits only fall
    nand.write(66, 2175, &[0x5A]);
    assert_eq!(nand.read(66, 2175, 1), [0]);
    nand.0.quiet();
    // without a write enable nothing happens
    nand.send(&Nand::row(0xD8, 64));
    assert_eq!(nand.read(65, 3, 5), b"hello");
    assert!(nand.0.found("signal"));
    // any page names its block
    assert_eq!(nand.erase(127), 0);
    assert_eq!(nand.read(65, 3, 5), [0xFF; 5]);
}

/// Table 18: 220 us for a page, 2 ms for a block, 46 us to read one; while it is busy it only tells its status.
#[test]
fn it_is_busy_as_long_as_the_data_sheet_says() {
    let mut nand = Nand::new();
    nand.unlock();
    for (enable, command, busy) in
        [(false, Nand::row(0x13, 5), 46), (true, Nand::row(0x10, 5), 220), (true, Nand::row(0xD8, 5), 2000)]
    {
        if enable {
            nand.send(&[0x06]);
        }
        nand.send(&command);
        nand.0.wait(MS * busy * 9 / 10_000);
        assert_eq!(nand.feature(0xC0) & 1, 1, "{busy}");
        nand.0.wait(MS * busy * 2 / 10_000);
        assert_eq!(nand.feature(0xC0) & 1, 0, "{busy}");
    }
    nand.0.quiet();
    nand.send(&Nand::row(0xD8, 5));
    nand.send(&Nand::row(0x13, 5));
    nand.send(&[0x9F, 0, 0, 0]);
    // no write enable, and a command while it was busy: neither hides the other
    let said = |what: &str| nand.0.fabric.findings().iter().filter(|finding| finding.message.contains(what)).count();
    assert_eq!((said("without a write enable"), said("while it was busy")), (1, 1), "{:#?}", nand.0.fabric.findings());
}

/// A reset ends an erase, and takes 75 us from there (table 18), also when the erase would have been over sooner.
#[test]
fn a_reset_takes_its_own_time() {
    let mut nand = Nand::new();
    nand.unlock();
    nand.write(5, 0, b"stays");
    nand.send(&[0x06]);
    nand.send(&Nand::row(0xD8, 5));
    nand.0.wait(MS * 1970 / 1000);
    nand.send(&[0xFF]);
    nand.0.wait(MS * 60 / 1000);
    assert_eq!(nand.feature(0xC0) & 1, 1);
    nand.0.wait(MS * 20 / 1000);
    assert_eq!(nand.feature(0xC0) & 1, 0);
    assert_eq!(nand.read(5, 0, 5), b"stays");
}

#[test]
fn wrong_order_and_too_many_writes_are_found() {
    let mut nand = Nand::new();
    nand.unlock();
    nand.write(3, 0, &[1]);
    for column in 0..3 {
        nand.write(3, 8 + column, &[1]);
    }
    nand.0.quiet();
    nand.write(3, 20, &[1]); // the fifth: NOP is 4
    assert!(nand.0.found("signal"), "{:?}", nand.0.fabric.findings());
    let mut nand = Nand::new();
    nand.unlock();
    nand.write(3, 0, &[1]);
    nand.write(66, 0, &[1]); // another block
    nand.0.quiet();
    nand.write(2, 0, &[1]);
    assert!(nand.0.found("signal"), "{:?}", nand.0.fabric.findings());
}

/// The lower sixteenth is locked by TB and 0111b (table 6): 64 blocks.
#[test]
fn a_part_can_be_locked() {
    let mut nand = Nand::new();
    nand.send(&[0x1F, 0xA0, 0x3C]);
    assert_eq!(nand.write(63 * 64, 0, b"x") & 0x08, 0x08);
    assert_eq!(nand.write(64 * 64, 0, b"x"), 0);
    assert_eq!(nand.erase(0) & 0x04, 0x04);
}

/// What a project keeps: a file with a page of 2176 bytes after the other, from which another chip starts.
#[test]
fn contents_go_to_a_file_and_back() {
    let mut nand = Nand::new();
    nand.unlock();
    nand.write(700, 5, b"kept");
    let file = std::env::temp_dir().join(format!("boardsim-nand-{}.img", std::process::id()));
    nand.0.give("save", file.to_str().unwrap());
    let image = std::fs::read(&file).unwrap();
    assert_eq!((image.len(), &image[700 * 2176 + 5..][..4]), (65536 * 2176, &b"kept"[..]));
    let mut chip = testbench::chip(
        "U1",
        "MT29F1G01ABAFDWB",
        &[("GND", "GND"), ("VDD", "+3V3"), ("CS", "CS"), ("SCK", "SCK"), ("SDI", "MOSI"), ("SDO", "MISO")],
    );
    chip.params.insert("image".into(), file.to_str().unwrap().into());
    let mut bench = Bench::new(vec![chip]);
    bench.drive("+3V3", 3.3);
    bench.wait(10 * MS);
    let mut other = Nand(bench);
    assert_eq!(other.read(700, 5, 5), b"kept\xFF");
    assert_eq!(other.read(701, 0, 2), [0xFF; 2]);
    std::fs::remove_file(file).unwrap();
}
