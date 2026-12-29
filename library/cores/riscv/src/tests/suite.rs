//! The official tests, riscv-software-src/riscv-tests (BSD). They are not in this repository: `RISCV_TESTS` names a folder with
//! `NAME.bin` files, linked for 0x8000_0000 in the environment "p". See `.spike/esp32c3/suite.sh`.

use super::{Device, machine};
use crate::{Config, Core, Stop};

/// Where the environment "p" keeps the number of the test, and 1 at the end.
const GP: usize = 3;

#[test]
fn official_tests() {
    let Ok(folder) = std::env::var("RISCV_TESTS") else { return };
    let (mut passed, mut failed) = (0, Vec::new());
    for file in std::fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_none_or(|extension| extension != "bin") {
            continue;
        }
        let (mut cpu, mut mem, ram) = machine(Config { triggers: 2, ..Config::GENERIC }, &[]);
        let bytes = std::fs::read(&path).unwrap();
        mem.block_mut(ram, 0..bytes.len()).unwrap().copy_from_slice(&bytes);
        let stop = cpu.run(&mut mem, &mut Device::default(), 1_000_000);
        if cpu.reg(GP) == 1 && stop == Stop::Deadline {
            passed += 1;
        } else {
            failed.push(format!("{}: test {}, pc {:x}, {stop:?}", path.display(), cpu.reg(GP) >> 1, cpu.pc()));
        }
    }
    assert!(failed.is_empty() && passed > 40, "{passed} passed, but\n{}", failed.join("\n"));
    println!("{passed} official tests passed");
}
