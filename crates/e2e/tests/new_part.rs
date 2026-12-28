//! A board with a part that nobody has seen, from the first `load` to the right reading, with nothing but the commands that an
//! agent has: the entry and the crate are made by `parts new`, then get the content that somebody wrote from the datasheet
//! (`boards/thermometer/tmp117`), and the unchanged program of the board reads the sensor over I2C.
//!
//! The program is skipped if it has not been built: `arduino-cli compile --fqbn esp32:esp32:esp32s3:CDCOnBoot=cdc,USBMode=hwcdc,FlashSize=8M
//! --output-dir .tools/sketches/thermometer crates/e2e/sketches/thermometer`
#![allow(clippy::unwrap_used)]
use control::{Desk, Keep};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;

struct Agent(Arc<Desk>);
impl Agent {
    #[track_caller]
    fn call(&self, command: &str, arguments: Value) -> Value {
        let arguments: Map<String, Value> = arguments.as_object().cloned().unwrap();
        self.0.call(command, arguments).unwrap_or_else(|why| panic!("{command}: {why}"))
    }
}

#[test]
fn from_an_unknown_part_to_the_right_reading() {
    linked::register();
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = here.join("boards/thermometer");
    // the place stays between runs, because what models are compiled from is compiled only once there
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("new-part");
    let library = folder.join("library");
    let _ = fs::remove_dir_all(library.join("tmp117"));
    let _ = fs::remove_dir_all(library.join("models"));
    fs::create_dir_all(&library).unwrap();
    fs::copy(source.join("thermometer.net"), folder.join("thermometer.net")).unwrap();
    let board = folder.join("thermometer.net");
    let agent = Agent(Desk::new(Keep::Here, None));

    let loaded = agent.call("load", json!({ "board": board }));
    assert_eq!(loaded["library_lacks"]["missing"][0]["parts"], json!(["U3"]), "{loaded}");
    agent.call("stop", json!({}));

    let made =
        agent.call("parts new", json!({ "part": "U3", "board": board, "model": "TMP117", "example": "words", "into": library }));
    assert_eq!(made["entry"], "tmp117");
    assert!(made["still_to_fill_in"].as_array().unwrap().len() > 5, "{made}");
    // what is not finished says so, and the example of a model works as it comes
    let unfinished = agent.call("parts check", json!({ "what": ["tmp117"], "into": library }));
    assert_eq!((&unfinished["good"], &unfinished["model"][0]["tests_passed"]), (&json!(false), &json!(2)), "{unfinished}");
    let entry = fs::read_to_string(library.join("tmp117/part.toml")).unwrap();
    for known in ["name = \"TMP117\"", "\"Texas Instruments\"", "tmp117.pdf", "\"5\" = \"VDD\"", "*WSON-6*", "TMP117MAIDRVR"] {
        assert!(entry.contains(known), "{known} is not in\n{entry}");
    }
    let loaded = agent.call("load", json!({ "board": board }));
    let why = loaded["library_lacks"]["missing"][0]["why"].as_str().unwrap();
    assert!(why.contains("part.toml") && why.contains("still to be filled in"), "{why}");
    agent.call("stop", json!({}));

    // now somebody has read the datasheet
    for (from, to) in
        [("part.toml", "tmp117/part.toml"), ("lib.rs", "models/tmp117/src/lib.rs"), ("chip.rs", "models/tmp117/tests/chip.rs")]
    {
        fs::copy(source.join("tmp117").join(from), library.join(to)).unwrap();
    }
    let checked = agent.call("parts check", json!({ "what": ["tmp117"], "into": library }));
    assert_eq!((&checked["good"], &checked["model"][0]["tests_passed"]), (&json!(true), &json!(3)), "{checked:#}");
    let trial = &checked["on_a_bench"];
    assert_eq!((&trial["runs"], &trial["answers_at"], &trial["findings"]), (&json!(true), &json!([73]), &json!([])));

    // the same program, without a restart, knows the part
    let loaded = agent.call("load", json!({ "board": board }));
    assert_eq!(loaded["library_lacks"]["missing"], json!([]), "{loaded}");
    let firmware = here.join("../../.tools/sketches/thermometer/thermometer.ino.merged.bin");
    if !firmware.is_file() {
        println!("skipped: {} is missing", firmware.display());
        return;
    }
    agent.call("program", json!({ "processor": "U1", "file": firmware }));
    agent.call("run", json!({ "seconds": 1.5 }));
    let first = agent.call("serial read", json!({}));
    // what the real one shows until its first conversion is complete
    assert!(first["text"].as_str().unwrap().contains("id 0117 temperature -256.0000"), "{first}");
    for celsius in [21.5, -12.5] {
        agent.call("set", json!({ "part": "U3", "key": "temperature_c", "value": celsius }));
        agent.call("run", json!({ "seconds": 3 }));
        let heard = agent.call("serial read", json!({}));
        let wanted = format!("id 0117 temperature {celsius:.4}\n");
        assert!(heard["text"].as_str().unwrap().ends_with(&wanted), "{celsius}: {heard}");
    }
    assert_eq!(agent.call("findings", json!({}))["findings"], json!([]));
}
