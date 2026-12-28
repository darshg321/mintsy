//! Every entry of the library alone on a bench, as `parts check` does it.
#![allow(clippy::unwrap_used)]
use library::Library;

#[test]
fn every_part_runs_on_a_bench_of_its_own() {
    linked::register();
    let library = Library::built_in().unwrap();
    let (mut tried, mut quiet, mut answered, mut wrong) = (0, 0, 0, Vec::new());
    for (entry, rule) in library.rules() {
        let Some(trial) = parts::trial(rule).unwrap() else { continue };
        tried += 1;
        quiet += u32::from(trial.findings.is_empty());
        answered += u32::from(!trial.answers_at.is_empty());
        // these need 1.8 V and 3.3 V at once, which is in no figure; `usb_entries` tries them
        if rule.model != "Ftdi" {
            wrong.extend(trial.problems().into_iter().map(|problem| format!("{} ({}): {problem}", entry.id, rule.model)));
        }
    }
    assert!(wrong.is_empty(), "{} of {tried}\n{}", wrong.len(), wrong.join("\n"));
    assert!(tried > 200 && quiet > tried * 8 / 10 && answered > 15, "{tried} tried, {quiet} quiet, {answered} answered");
}

/// An entry for a chip with two supplies, as an agent wrote it who had not heard of `two_supplies`: the bench has to try the pins
/// that the package has, and the pins tell that there are two supplies.
#[test]
fn two_supplies_are_told_by_their_pins() {
    let folder = std::env::temp_dir().join(format!("boardsim-two-supplies-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("shifter")).unwrap();
    let entry = r##"name = "XY4T245"
description = "Two bits from one supply to another"
status = "assumed"
model = "Logic"
[rules]
supply = { value = [1.2, 3.6], source = "invented" }
levels = { value = [{ from = 0, share = [0.3, 0.7] }], source = "invented" }
ohms = { value = 50, source = "invented" }
[[cell]]
units = "12"
in = ["OE", "DIR", "A#", "B#"]
out = ["A#", "B#"]
rows = ["HXXX:ZZ", "LHDX:ZD", "LLXD:DZ"]
[[package]]
footprint = ["*"]
pads = { 1 = "VCCA", 2 = "DIR", 3 = "A1", 4 = "A2", 5 = "GND", 6 = "OE", 7 = "B2", 8 = "B1", 9 = "VCCB" }
[[match]]
when = [{ id = ["XY4T245*"] }]
"##;
    std::fs::write(folder.join("shifter/part.toml"), entry).unwrap();
    let library = Library::open(&[library::Shelf { folder: folder.clone(), user: true, index: false }]).unwrap();
    let (_, rule) = library.rules().find(|(entry, _)| entry.id == "shifter").unwrap();
    let trial = parts::trial(rule).unwrap().unwrap();
    std::fs::remove_dir_all(folder).unwrap();
    assert!(trial.runs && trial.findings.is_empty(), "{trial:?}");
    assert_eq!(trial.supplies.keys().collect::<Vec<_>>(), ["VCCA", "VCCB"]);
}
