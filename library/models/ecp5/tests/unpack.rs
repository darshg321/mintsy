//! Every setting that `ecpunpack` of Project Trellis finds in a bitstream must be found here too. The bitstreams are those that
//! `tools/ecp5-bits.sh` builds, or any others: `ECP5_BITSTREAMS` names their folder.
#![allow(clippy::unwrap_used)]
mod common;
use ecp5::bitstream::Image;
use ecp5::cram::Settings;
use ecp5::database::database;

#[test]
fn settings_equal_ecpunpack() {
    let Some(files) = common::bitstreams() else { return };
    let Some(unpack) = common::tool("ecpunpack") else { return };
    for file in files {
        let image = Image::read(&std::fs::read(&file).unwrap()).unwrap();
        let text = common::output_of(&unpack, &file);
        let database = database();
        let device = database.by_name(image.device).unwrap();
        let mut tile = None;
        let (mut checked, mut wrong) = (0, Vec::new());
        for line in text.lines() {
            let words: Vec<&str> = line.split_whitespace().collect();
            match words[..] {
                [".tile", name] => {
                    let (place, kind) = name.split_once(':').unwrap();
                    let (row, column) = common::place(place);
                    let of_kind = |tile: &&ecp5::database::Tile| {
                        database.name(database.kinds[usize::from(tile.kind)].name) == kind
                    };
                    tile = device.at(row, column).find(of_kind);
                    assert!(tile.is_some(), "no {name}");
                    checked += 1;
                }
                [kind @ ("arc:" | "enum:" | "word:"), name, value] => {
                    let settings = Settings::new(database, &image.cram, tile.unwrap()).unwrap();
                    let found = match kind {
                        "arc:" => {
                            let mux = settings.kind.muxes.iter().find(|mux| database.name(mux.sink) == name).unwrap();
                            settings.source(mux).map(|source| database.name(source.0).to_string())
                        }
                        "enum:" => settings.choice(database, name).map(String::from),
                        _ => settings.word(database, name).map(|word| format!("{word:0width$b}", width = value.len())),
                    };
                    checked += 1;
                    if found.as_deref() != Some(value) {
                        wrong.push(format!("{} {name}: {found:?} instead of {value}", database.name(settings.kind.name)));
                    }
                }
                _ => {}
            }
        }
        // the block RAM by its number
        let mut lines = text.lines();
        while let Some(line) = lines.find(|line| line.starts_with(".bram_init")) {
            let number: u16 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
            let expected: Vec<u16> = lines
                .by_ref()
                .take_while(|line| !line.is_empty())
                .flat_map(|line| line.split_whitespace())
                .map(|word| u16::from_str_radix(word, 16).unwrap())
                .collect();
            let ours = image.ebr.iter().find(|ebr| ebr.0 == number).unwrap();
            assert_eq!(expected[..], ours.1[..], "block RAM {number}");
            checked += 2048;
        }
        assert!(wrong.is_empty(), "{file:?}: {} wrong\n{}", wrong.len(), wrong[..wrong.len().min(20)].join("\n"));
        assert!(checked > 100);
        eprintln!("{file:?}: {checked} settings are equal");
    }
}
