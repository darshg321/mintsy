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
