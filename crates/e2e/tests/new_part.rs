//! A board with a part that nobody has seen, from the first `load` to the right reading, with nothing but the commands that an
//! agent has: the entry and the crate are made by `parts new`, then get the content that somebody wrote from the datasheet
//! (`boards/thermometer/nb4711`), and the unchanged program of the board reads the sensor over I2C.
//!
//! The program is skipped if it has not been built: `arduino-cli compile --fqbn esp32:esp32:esp32s3:CDCOnBoot=cdc,USBMode=hwcdc,FlashSize=8M
//! --output-dir .tools/sketches/thermometer crates/e2e/sketches/thermometer`
#![allow(clippy::unwrap_used)]
use control::{Desk, Keep};
use serde_json::{Map, Value, json};
use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

struct Agent(Arc<Desk>);
impl Agent {
    #[track_caller]
    fn call(&self, command: &str, arguments: Value) -> Value {
        let arguments: Map<String, Value> = arguments.as_object().cloned().unwrap();
        self.0.call(command, arguments).unwrap_or_else(|why| panic!("{command}: {why}"))
    }
}

/// A PDF file with these lines of text; a form feed begins a page.
fn pdf(text: &str) -> String {
    let pages: Vec<&str> = text.split('\u{c}').collect();
    let kids: String = (0..pages.len()).map(|n| format!("{} 0 R ", 4 + 2 * n)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    for (n, page) in pages.iter().enumerate() {
        let lines: String = page.lines().map(|line| format!("({line}) Tj 0 -20 Td ")).collect();
        let stream = format!("BT /F1 10 Tf 40 760 Td {lines}ET");
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 700 800] /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>",
            5 + 2 * n
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()));
    }
    let (mut file, mut places) = ("%PDF-1.4\n".to_owned(), String::new());
    for (n, object) in objects.iter().enumerate() {
        writeln!(places, "{:010} 00000 n ", file.len()).unwrap();
        writeln!(file, "{} 0 obj\n{object}\nendobj", n + 1).unwrap();
    }
    let (start, count) = (file.len(), objects.len() + 1);
    let end = format!("trailer << /Size {count} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n");
    file + &format!("xref\n0 {count}\n0000000000 65535 f \n{places}{end}")
}

#[test]
fn from_an_unknown_part_to_the_right_reading() {
    control::keep_apart();
    linked::register();
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = here.join("boards/thermometer");
    // the place stays between runs, because what models are compiled from is compiled only once there
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("new-part");
    let library = folder.join("library");
    let _ = fs::remove_dir_all(library.join("nb4711"));
    let _ = fs::remove_dir_all(library.join("models"));
    fs::create_dir_all(&library).unwrap();
    fs::copy(source.join("thermometer.net"), folder.join("thermometer.net")).unwrap();
    let board = folder.join("thermometer.net");
    let agent = Agent(Desk::new(Keep::Here, None));

    let loaded = agent.call("load", json!({ "board": board, "temporary": true }));
    assert_eq!(loaded["library_lacks"]["missing"][0]["parts"], json!(["U3"]), "{loaded}");
    agent.call("stop", json!({}));

    let made =
        agent.call("parts new", json!({ "part": "U3", "board": board, "model": "NB4711", "example": "words", "into": library }));
    assert_eq!(made["entry"], "nb4711");
    assert!(made["still_to_fill_in"].as_array().unwrap().len() > 5, "{made}");
    // what is not finished says so, and the example of a model works as it comes
    let unfinished = agent.call("parts check", json!({ "what": ["nb4711"], "into": library }));
    assert_eq!((&unfinished["good"], &unfinished["model"][0]["tests_passed"]), (&json!(false), &json!(2)), "{unfinished}");
    let entry = fs::read_to_string(library.join("nb4711/part.toml")).unwrap();
    for known in ["name = \"NB4711\"", "\"Nobody\"", "nb4711.pdf", "\"5\" = \"VDD\"", "*WSON-6*", "NB4711-DRV"] {
        assert!(entry.contains(known), "{known} is not in\n{entry}");
    }
    let loaded = agent.call("load", json!({ "board": board, "temporary": true }));
    let why = loaded["library_lacks"]["missing"][0]["why"].as_str().unwrap();
    assert!(why.contains("part.toml") && why.contains("still to be filled in"), "{why}");
    agent.call("stop", json!({}));

    // now somebody has read the datasheet
    for (from, to) in
        [("part.toml", "nb4711/part.toml"), ("lib.rs", "models/nb4711/src/lib.rs"), ("chip.rs", "models/nb4711/tests/chip.rs")]
    {
        fs::copy(source.join("nb4711").join(from), library.join(to)).unwrap();
    }
    let document = folder.join("saved.pdf");
    fs::write(&document, pdf(&fs::read_to_string(source.join("nb4711/datasheet.txt")).unwrap())).unwrap();
    let fetched = agent.call("parts fetch", json!({ "what": ["nb4711"], "into": library, "file": document }));
    assert_eq!((&fetched["good"], &fetched["fetched"][0]["title"]), (&json!(true), &json!("nb4711")), "{fetched}");
    let checked = agent.call("parts check", json!({ "what": ["nb4711"], "into": library }));
    assert_eq!((&checked["good"], &checked["model"][0]["tests_passed"]), (&json!(true), &json!(3)), "{checked:#}");
    assert_eq!(checked["missing"], json!([]), "{checked:#}");
    if Command::new("pdftotext").arg("-v").output().is_ok() {
        assert_eq!(
            (&checked["datasheet"]["agree"], &checked["datasheet"]["to_be_checked_by_eye"]),
            (&json!(10), &json!(1)),
            "{checked:#}"
        );
    }
    let trial = &checked["on_a_bench"];
    assert_eq!((&trial["runs"], &trial["answers_at"], &trial["findings"]), (&json!(true), &json!([73]), &json!([])));

    // the same program, without a restart, knows the part
    let loaded = agent.call("load", json!({ "board": board, "temporary": true }));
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
    assert!(first["text"].as_str().unwrap().contains("id 4711 temperature -256.0000"), "{first}");
    for celsius in [21.5, -12.5] {
        agent.call("set", json!({ "part": "U3", "key": "temperature_c", "value": celsius }));
        agent.call("run", json!({ "seconds": 3 }));
        let heard = agent.call("serial read", json!({}));
        let wanted = format!("id 4711 temperature {celsius:.4}\n");
        assert!(heard["text"].as_str().unwrap().ends_with(&wanted), "{celsius}: {heard}");
    }
    assert_eq!(agent.call("findings", json!({}))["findings"], json!([]));
}
