//! The big demos of Icey with their own scripts, which judge the board against a model on the computer.
#![allow(clippy::unwrap_used)]
use e2e::icey::{printed, project, with_design};
use e2e::{board, exec, missing, scratch};
use std::process::Command;

/// "generations run flat out all match the `NumPy` reference cell for cell", 178,540 of them per second, for 0.1 s and the way to
/// the board and back. The script counts 0.1 s by the clock on the wall, so on a busy computer it may be a little more.
#[test]
fn life_is_right_in_every_cell() {
    let Some(project) = project() else { return };
    let design = project.firmware.join("build/life/life.bin");
    if !design.is_file() {
        return missing(design.display());
    }
    let result = exec(&with_design("life", &design), false, &project.tool(&["examples/icestudio/life.py", "--verify"]));
    let text = printed(&result);
    assert!(text.contains("PASS: the FPGA matches the reference exactly"), "{text}");
    let flat_out = text.lines().find_map(|line| line.strip_prefix("flat out: ")?.split(' ').next()).unwrap();
    let generations: f64 = flat_out.replace(',', "").parse().unwrap();
    assert!((17_854.0..25_000.0).contains(&generations), "{generations}");
}

/// A Tiny Tapeout chip in the FPGA reads handwritten digits from a photo: "90/90 digits from 3 test photos match the model of the
/// chip (all 10 scores, VALID, 7-seg)". This is one of the photos.
#[test]
fn countless_reads_the_digits_of_a_photo() {
    let (Some(project), Some(home)) = (project(), std::env::home_dir()) else { return };
    let chip = home.join("coding/countless");
    let built = project.firmware.join("tt/build/tt_um_darshg321_countless/tt_um_darshg321_countless.bin");
    for needed in [&chip.join("info.yaml"), &built] {
        if !needed.is_file() {
            return missing(needed.display());
        }
    }
    // the script writes beside itself, so it runs in a copy
    let copy = scratch().join("countless");
    std::fs::create_dir_all(&copy).unwrap();
    let parts = ["countless", "tt", "tools", "icey.pcf", "countless-demo.sh"].map(|name| project.firmware.join(name));
    assert!(Command::new("cp").arg("-ru").args(parts).arg(&copy).status().unwrap().success());
    let script = format!(
        "exec bash {0}/countless-demo.sh --project {1} --out {0}/out {0}/countless/example/digits.jpg",
        copy.display(),
        chip.display()
    );
    let result = exec(&board("icey"), true, &["bash".to_owned(), "-c".to_owned(), script]);
    let text = printed(&result);
    assert!(result["exit_code"] == 0 && text.contains("(chip matched the model on 30/30)"), "{text}");
}
