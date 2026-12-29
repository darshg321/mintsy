//! Bitaxe Gamma 601, a board of other people with an ESP32-S3-WROOM-1, with two releases of its maker's firmware, one made with ESP-IDF 5 and one
//! with ESP-IDF 6. `tools/fetch-board.sh bitaxe-gamma` and `tools/fetch-bitaxe.sh` get what these tests need.
//!
//! The regulator of the miner's core voltage, TPS546D24, has no model, so the firmware finds nobody at its address and says so.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board, is_here, missing, scratch};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn release(version: &str) -> PathBuf {
    let file = format!("../../.ref/firmware/bitaxe-gamma/esp-miner-factory-601-{version}.bin");
    Path::new(env!("CARGO_MANIFEST_DIR")).join(file)
}

/// The board with this release in place of its own.
fn with(version: &str) -> Option<PathBuf> {
    if !is_here("bitaxe-gamma") {
        return None;
    }
    if !release(version).is_file() {
        missing(release(version).display());
        return None;
    }
    let file = scratch().join(format!("bitaxe-{version}.toml"));
    let base = board("bitaxe-gamma/board.toml");
    let program = release(version).display().to_string();
    let text = format!("[board]\nextends = \"{}\"\nname = \"bitaxe\"\n[program.U4]\nfile = \"{program}\"\n", base.display());
    std::fs::write(&file, text).unwrap();
    Some(file)
}

/// Both releases start for good, one of them with a core that waits while the other one has frozen the caches (ESP-IDF 6). The figures are
/// those of the firmware's sources: NVS, the display of 128 x 32 points at 0x3C, 400 kHz.
#[test]
fn both_releases_start() {
    for version in ["v2.14.2", "v2.15.4"] {
        let Some(file) = with(version) else { return };
        let session = Session::load(&file, &[]);
        session.run(0.7);
        let nets = json!({ "nets": ["/SCL", "/SDA"], "seconds": 0.3, "full": true });
        let recorded = session.ask("capture", &nets);
        let edges: Vec<u64> =
            recorded["nets"][0]["edge_list"].as_array().unwrap().iter().map(|edge| edge[0].as_u64().unwrap()).collect();
        let halves: BTreeSet<u64> = edges.windows(2).map(|pair| pair[1] - pair[0]).filter(|time| *time < 2000).collect();
        // 102 clocks of 25 ns in each period, which ESP-IDF sets for 400 kHz
        assert!(edges.len() > 1000 && halves.iter().all(|half| (1240..1400).contains(half)), "{version}: {halves:?}");
        session.run(3.0);
        let text = session.ask("serial read", &json!({}))["text"].as_str().unwrap().to_owned();
        for words in
            ["Welcome to the bitaxe", "Device Model: Gamma", "Board Version: 601", &format!("Firmware Version: {version}")]
        {
            assert!(text.contains(words), "{version}, {words}: {text}");
        }
        assert_eq!(text.matches("Welcome to the bitaxe").count(), 1, "{version} starts more than once: {text}");
        assert!(!text.contains("Guru Meditation"), "{version}: {text}");
        assert!(!text.contains("no display connected"), "{version}: {text}");
        assert!((session.volts("/3V3") - 3.3).abs() < 0.05, "{}", session.volts("/3V3"));
        assert_eq!(session.findings("U4"), Vec::<Value>::new(), "{version}");
        // the firmware writes on its display, which is dark without that
        let screen = session.screen("OLED1");
        let lit = screen.rgb.chunks(3).filter(|pixel| *pixel != &screen.rgb[..3]).count();
        assert!(lit > 50, "{version}: {lit} pixels");
        // its module hangs on J3 with its pins at the right, for which the firmware turns the picture (A0, C0): on the maker's photo it is
        // the right way up. Its lines begin at the left
        assert_eq!(session.ask("settings", &json!({ "part": "OLED1" }))["settings"]["OLED1"][0]["value"], 180);
        let lit_in = |columns: std::ops::Range<u32>| {
            let at = |x: u32, y: u32| 3 * (y * screen.width + x) as usize;
            let all = columns.flat_map(|x| (0..screen.height).map(move |y| (x, y)));
            all.filter(|(x, y)| screen.rgb[at(*x, *y)..][..3].iter().any(|part| *part > 60)).count()
        };
        assert!(lit_in(0..32) > lit_in(96..128), "{version}: {} and {}", lit_in(0..32), lit_in(96..128));

        // the counters of the chip start with the chip, however long its reset button was held
        session.ask("hold", &json!({ "part": "SW1" }));
        session.run(1.0);
        session.ask("release", &json!({ "part": "SW1" }));
        session.run(0.3);
        let text = session.ask("serial read", &json!({}))["text"].as_str().unwrap().to_owned();
        let time = text.split(") boot: ESP-IDF").next().and_then(|before| before.rsplit('(').next());
        let time = time.and_then(|time| time.parse::<u32>().ok());
        assert!(time.is_some_and(|milliseconds| milliseconds < 100), "{version}: {time:?} in {text}");
    }
}

/// The unmodified esptool brings the running board into its boot ROM, writes to the partition for core dumps, checks what it has written and
/// starts the board again. The whole image takes four minutes, on the board as here, so that is not done each time.
#[test]
fn esptool_writes_to_the_running_board() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tools/arduino/data/packages/esp32/tools/esptool_py");
    let Some(version) = std::fs::read_dir(&folder).ok().and_then(|versions| versions.flatten().next()) else {
        return missing(folder.display());
    };
    let Some(file) = with("v2.15.4") else { return };
    let session = Session::load(&file, &[]);
    session.run(1.5);
    // nothing in it repeats, so it cannot be packed
    let mut state = 1_u32;
    let bytes: Vec<u8> = std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    })
    .take(48 << 10)
    .collect();
    let part = scratch().join("bitaxe-coredump.bin");
    std::fs::write(&part, bytes).unwrap();
    let esptool = version.path().join("esptool").to_str().unwrap().to_owned();
    let words = [esptool.as_str(), "--port", "/dev/ttyACM0", "write-flash", "0xf12000", part.to_str().unwrap()];
    session.start(&words.map(str::to_owned));
    let said = session.ends();
    for words in ["ESP32-S3 (QFN56)", "USB-Serial/JTAG", "Hash of data verified"] {
        assert!(said.contains(words), "{words}: {said}");
    }
    session.ask("serial read", &json!({}));
    session.run(1.5);
    let text = session.ask("serial read", &json!({}))["text"].as_str().unwrap().to_owned();
    assert!(text.contains("Welcome to the bitaxe"), "{text}");
}
