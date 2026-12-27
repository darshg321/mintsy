//! Comparisons with independent references. The generators are development tools outside the crate, `.spike/xtensa`.

use std::io::BufRead;

use crate::decode::length;
use crate::disasm::disassemble;

/// The same instruction written the same way: `objdump` uses tabs, symbols in <> and values of literals in ().
fn normalize(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for letter in text.chars() {
        match letter {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            _ if depth > 0 => {}
            '\t' => out.push(' '),
            _ => out.push(letter),
        }
    }
    out.trim().to_owned()
}

/// Operands that are plain hexadecimal addresses in one listing and `0x...` in the other become equal.
fn same(ours: &str, theirs: &str) -> bool {
    let number = |text: &str| u32::from_str_radix(text.trim_start_matches("0x"), 16).ok();
    let (ours, theirs): (Vec<_>, Vec<_>) = (ours.split([' ', ',']).collect(), theirs.split([' ', ',']).collect());
    ours.len() == theirs.len()
        && ours.iter().zip(&theirs).all(|(ours, theirs)| {
            ours == theirs || ours.starts_with("0x") && number(ours).is_some() && number(ours) == number(theirs)
        })
}

/// Lines of `objdump -d`: `address:<tab>bytes<tab>name<tab>operands`. Returns how many were compared.
///
/// `image` holds the bytes, starting at address 0, if the listing also shows data: of that it shows one byte only.
fn check_listing(listing: impl BufRead, only_multiples_of: u32, image: &[u8]) -> usize {
    let (mut checked, mut wrong) = (0, 0);
    for line in listing.lines() {
        let line = line.unwrap();
        let mut fields = line.splitn(3, '\t');
        let (Some(address), Some(bytes), Some(text)) = (fields.next(), fields.next(), fields.next()) else { continue };
        let Ok(address) = u32::from_str_radix(address.trim().trim_end_matches(':'), 16) else { continue };
        // literals have no text
        if address % only_multiples_of != 0 || text.trim().is_empty() {
            continue;
        }
        // written as one number, unless it is data
        let digits: String = bytes.split_whitespace().collect();
        let theirs = normalize(text);
        let unknown = theirs.starts_with(".byte");
        // with an image the bytes are not in the order of a number
        let word = if image.is_empty() {
            u32::from_str_radix(&digits, 16).unwrap()
        } else {
            let Some(bytes) = image.get(address as usize..address as usize + 4) else { continue };
            u32::from_le_bytes(bytes.try_into().unwrap())
        };
        let ours = disassemble(word, address);
        checked += 1;
        let fine = if unknown {
            image.is_empty() || ours.starts_with("unknown")
        } else {
            digits.len() as u32 == 2 * length(word as u8) && same(&ours, &theirs)
        };
        if !fine {
            wrong += 1;
            if wrong <= 60 {
                println!("{address:#x} {word:06x}: {ours} | {theirs}");
            }
        }
    }
    assert_eq!(wrong, 0, "of {checked}");
    checked
}

/// `XTENSA_LISTING=file cargo test -p xtensa listing -- --nocapture`. For a listing of a raw image with data in it, give
/// that as `XTENSA_IMAGE`, and `XTENSA_STEP` if only every so many bytes start an instruction.
#[test]
fn listing_from_a_file() {
    if let Ok(path) = std::env::var("XTENSA_LISTING") {
        let step = std::env::var("XTENSA_STEP").map_or(1, |step| step.parse().unwrap());
        let image = std::env::var("XTENSA_IMAGE").map_or(Vec::new(), |path| std::fs::read(path).unwrap());
        let file = std::io::BufReader::new(std::fs::File::open(path).unwrap());
        let checked = check_listing(file, step, &image);
        println!("{checked} instructions agree");
        assert!(checked > 0);
    }
}

/// Three of every instruction that `objdump` knows, with random operands, and words that are none. Lines are
/// `address word text`. The full comparison, with every 24-bit word, was done with `listing_from_a_file`.
#[test]
fn decodes_like_objdump() {
    let mut names = std::collections::BTreeSet::new();
    for line in include_str!("../testdata/decode.txt").lines() {
        let mut fields = line.splitn(3, ' ');
        let mut hex = || u32::from_str_radix(fields.next().unwrap(), 16).unwrap();
        let (address, word) = (hex(), hex());
        let (ours, theirs) = (disassemble(word, address), normalize(fields.next().unwrap()));
        if theirs == "-" {
            assert!(ours.starts_with("unknown"), "{line}: {ours}");
        } else {
            assert!(same(&ours, &theirs), "{line}: {ours}");
            names.insert(theirs.split(' ').next().unwrap().to_owned());
        }
    }
    assert!(names.len() >= 730, "only {} instructions", names.len());
}
