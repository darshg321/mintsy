//! Commands on our own example board, with all models linked: it does not matter which of them have been compiled for the program.
#![allow(clippy::unwrap_used)]
use control::{Desk, Keep};
use serde_json::{Value, json};

/// Our own example board with parts taken off: `check` and the review say the same, and the review says it once.
#[test]
fn a_missing_capacitor_and_a_chip_that_cannot_start() {
    control::keep_apart();
    linked::register();
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards/demo");
    let desk = Desk::new(Keep::Here, None);
    let ask = |name: &str, faults: &[String]| {
        let args = json!({ "board": folder, "faults": faults });
        desk.call(name, args.as_object().unwrap().clone()).unwrap()
    };
    let loaded = kicad::load_board(&folder, kicad::Source::Schematic, &[]).unwrap();
    let at = |part: &str, pin: &str| {
        let part = loaded.spec.parts.iter().find(|own| own.reference == part).unwrap();
        part.pins.iter().find(|own| own.name == pin).unwrap().net.clone()
    };
    let without = |net: Option<String>| -> Vec<String> {
        let there = loaded.spec.parts.iter().filter(|own| own.model == "Capacitor" && own.pins.iter().any(|pin| pin.net == net));
        there.map(|own| format!("remove {}", own.reference)).collect()
    };
    let count = |review: &Value, words: &str| review.to_string().matches(words).count();
    let good = ask("review", &[]);
    assert!(!good["decision"].as_str().unwrap().contains("Do not order"), "{good:#}");
    assert_eq!((count(&good, "keep their supply"), count(&good, "The capacitors that data sheets ask for are there")), (1, 1));
    assert_eq!(ask("check", &[])["good"], true);
    // the regulator has nothing at its output, which its data sheet asks for "to be stable"
    let missing = without(at("U4", "OUT"));
    assert!(!missing.is_empty());
    let check = ask("check", &missing);
    assert!(check["good"] == false && count(&check, "U4 has no capacitor") == 1, "{check:#}");
    let review = ask("review", &missing);
    assert!(review["decision"].as_str().unwrap().starts_with("Do not order it like this"), "{review:#}");
    for word in ["keep their supply", "supplies that change nothing", "are there\""] {
        assert_eq!(count(&review, word), 0, "{word}: {review:#}");
    }
    assert_eq!(count(&review, "without which it may oscillate"), 1, "{review:#}");
    // a processor whose core has no capacitors does not start
    let missing = [without(at("U1", "VCAP_1")), without(at("U1", "VCAP_2"))].concat();
    assert_eq!(ask("check", &missing)["good"], false);
    let review = ask("review", &missing);
    assert!(review["decision"].as_str().unwrap().starts_with("Do not order it like this"), "{review:#}");
    assert_eq!((count(&review, "to ground (it needs"), count(&review, "\"serious\"")), (0, 1), "said once: {review:#}");
    // when it is fitted again nothing is left of it
    assert_eq!(count(&ask("check", &[]), "data sheet"), 0);
}
