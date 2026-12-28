//! The parser and the order of the configuration bits against `iceunpack`, on the example bitstreams of a real board.
//! `ICE40_BITSTREAMS` names a folder with `.bin` files; without it and `iceunpack` the comparison is skipped.
#![allow(clippy::unwrap_used)]
use ice40::bitstream::{Bitstream, Fault, Jump, Loader, Speed, Step, vector};
use ice40::{chipdb, cram};
use std::path::Path;
use std::process::Command;

/// A small but complete image for an LP384: 182 x 80 bits in four banks.
fn image(speed: u8, flags: u8) -> Vec<u8> {
    let mut body = vec![0x51, speed, 0x01, 0x05];
    let from = body.len();
    body.extend([0x92, 0, flags, 0x62, 0, 181, 0x72, 0, 80, 0x82, 0, 0]);
    for bank in 0..4 {
        body.extend([0x11, bank, 0x01, 0x01]);
        body.extend((0..182 * 80 / 8).map(|i| (i % 251) as u8 ^ bank));
        body.extend([0, 0]);
    }
    body.push(0x22);
    // bit by bit, unlike the table-free loop in the crate
    let mut crc: u32 = 0xFFFF;
    for bit in body[from..].iter().flat_map(|b| (0..8).rev().map(move |i| u32::from(b >> i & 1))) {
        crc = crc << 1 ^ if (crc >> 15 & 1) == bit { 0 } else { 0x1021 };
        crc &= 0xFFFF;
    }
    body.extend([(crc >> 8) as u8, crc as u8, 0x01, 0x06, 0x00]);
    [&[0xFF, 0x00][..], b"made by hand\0", &[0x00, 0xFF, 0x7E, 0xAA, 0x99, 0x7E], &body].concat()
}

#[test]
fn reads_options_comment_and_unaligned_rows() {
    let data = image(1, 0x21);
    let parsed = Bitstream::parse(&data).unwrap();
    assert_eq!((parsed.speed, parsed.no_sleep, parsed.warm_boot), (Speed::Medium, true, true));
    assert_eq!(parsed.comment, "made by hand");
    assert_eq!(parsed.length, data.len() - 1);
    assert_eq!(parsed.die(), Ok("384"));
    // row 1 starts at bit 182, which is bit 6 of byte 22
    let byte = |bank: u8, i: usize| (i % 251) as u8 ^ bank;
    for (bank, x, y) in [(0, 0, 0), (1, 0, 1), (2, 181, 79), (3, 5, 40), (3, 77, 63)] {
        let at = y * 182 + x;
        let expected = byte(bank, at / 8) >> (7 - at % 8) & 1 == 1;
        assert_eq!(parsed.cram[usize::from(bank)].bit(x, y), expected, "bank {bank} {x} {y}");
    }
    let ones = parsed.cram[0].ones().count();
    assert_eq!(ones, (0..182 * 80 / 8).map(|i| byte(0, i).count_ones() as usize).sum::<usize>());
}

#[test]
fn refuses_bad_files_with_a_reason() {
    let good = image(0, 0);
    assert_eq!(Bitstream::parse(b"\x7fELF not a bitstream"), Err(Fault::NoSync));
    assert_eq!(Bitstream::parse(&[]), Err(Fault::NoSync));
    assert_eq!(Bitstream::parse(&good[..500]), Err(Fault::Short(500)));
    let mut damaged = good.clone();
    damaged[1000] ^= 0x10;
    assert!(matches!(Bitstream::parse(&damaged), Err(Fault::Crc { .. })));
    let mut odd = good.clone();
    let sync = odd.windows(4).position(|w| w == [0x7E, 0xAA, 0x99, 0x7E]).unwrap();
    odd[sync + 4] = 0xB1;
    let fault = Bitstream::parse(&odd).unwrap_err();
    assert!(matches!(fault, Fault::UnknownCommand { command: 0xB1, .. }), "{fault}");
    // every cut and a wrong byte anywhere must be survived
    for at in 0..good.len() {
        let mut wrong = good[..at].to_vec();
        let _ = Bitstream::parse(&wrong);
        wrong.extend(&good[at..]);
        wrong[at] = !wrong[at];
        let _ = Bitstream::parse(&wrong);
    }
}

#[test]
fn follows_the_header_of_a_multi_image_file() {
    // as `icemulti.cc` writes it: sync, boot mode, address, bank offset, reboot; 32 bytes each
    let header = |address: u32| {
        let [_, a, b, c] = address.to_be_bytes();
        let mut h = vec![0x7E, 0xAA, 0x99, 0x7E, 0x92, 0, 0, 0x44, 0x03, a, b, c, 0x82, 0, 0, 0x01, 0x08];
        h.resize(32, 0);
        h
    };
    let mut file: Vec<u8> = [1024, 1024, 16384, 1024, 1024].into_iter().flat_map(header).collect();
    file.resize(1024, 0xFF);
    file.extend(image(0, 0));
    file.resize(16384, 0xFF);
    file.extend(image(2, 1));
    assert_eq!(Bitstream::parse(&file).unwrap().speed, Speed::Low);
    // a warm boot of image 1 starts at the third header, which leads to the second image
    let mut loader = Loader::default();
    let steps = file[vector(1) as usize..].iter().map(|b| loader.push(*b));
    let Some(Step::Jump(jump)) = steps.into_iter().find(|s| *s != Step::More) else { panic!("no jump") };
    assert_eq!(jump, Jump { cold_boot: false, address: 16384 });
    assert_eq!(Bitstream::parse(&file[jump.address as usize..]).unwrap().speed, Speed::High);
    // a header that leads out of the file
    assert_eq!(Bitstream::parse(&file[..1000]), Err(Fault::BadJump { address: 1024 }));
}

/// Our bits written as an `.asc` file, compared with what `iceunpack` writes.
fn compare(path: &Path) {
    let name = path.display();
    let data = std::fs::read(path).unwrap();
    let image = Bitstream::parse(&data).unwrap();
    let device = chipdb::device(image.die().unwrap()).unwrap();
    let output = Command::new("iceunpack").arg(path).output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let mut lines = text.lines();
    let (mut tiles, mut rams) = (0, 0);
    while let Some(line) = lines.next() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() != 3 || !line.starts_with('.') {
            continue;
        }
        let (x, y) = (f[1].parse().unwrap(), f[2].parse().unwrap());
        if f[0] == ".ram_data" {
            let words = cram::ram_words(&image, device, x, y);
            for row in 0..16 {
                let expected: Vec<_> = (0..16).rev().map(|i| format!("{:04x}", words[row * 16 + i])).collect();
                assert_eq!(lines.next().unwrap(), expected.concat(), "{name} RAM {x} {y} row {row}");
            }
            rams += 1;
        } else if f[0].ends_with("_tile") {
            for (row, bits) in cram::tile(&image, device, x, y).iter().enumerate() {
                let theirs = lines.next().unwrap();
                let ours: String = (0..theirs.len()).map(|c| if bits >> c & 1 == 1 { '1' } else { '0' }).collect();
                assert_eq!(theirs, ours, "{name} {line} row {row}");
            }
            tiles += 1;
        }
    }
    assert_eq!(tiles, device.coordinates().count(), "{name}");
    eprintln!("{name}: {tiles} tiles and {rams} RAMs equal");
}

#[test]
fn tiles_equal_iceunpack() {
    let Some(folder) = std::env::var_os("ICE40_BITSTREAMS") else {
        eprintln!("SKIPPED: set ICE40_BITSTREAMS to a folder with .bin files to compare them with iceunpack");
        return;
    };
    let mut count = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "bin") {
            compare(&path);
            count += 1;
        }
    }
    assert!(count > 0, "no .bin files in ICE40_BITSTREAMS");
}
