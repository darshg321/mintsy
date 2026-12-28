//! Models as files: compiled, loaded, used on a board, refused when they do not fit, and dead instead of deadly when they panic.
//! One test, because it starts a compiler and the loader has one memory for the whole program.
use board::{BoardSpec, Fabric, PartSpec, PinSpec};
use std::fs;
use std::path::Path;

/// A model that counts what it is told and breaks down when asked to.
const MODEL: &str = r#"
use board::{Ctx, Model, Part, PartSpec};
use serde_json::{Value, json};
pub const PROBE: Model = Model { name: "Probe", roles: &["A"], ..Model::CHIP };
struct Probe(u32);
impl Part for Probe {
    fn start(&mut self, ctx: &mut Ctx) {
        let pin = ctx.pin("A").expect("a pin");
        ctx.drive(pin, 3.3, 30.0);
        ctx.after(1_000, 0);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        self.0 += 1;
        assert!(self.0 < 1_000, "{} is enough", self.0);
        ctx.after(1_000, 0);
    }
    fn describe(&self) -> Value {
        json!({ "count": self.0 })
    }
}
board::module! { parts: { &PROBE => |_: &PartSpec| Some(Box::new(Probe(0))) } }
"#;

fn board(reference: &str) -> Fabric {
    let pin = PinSpec { number: "1".into(), name: "A".into(), net: Some("NET".into()) };
    let part = PartSpec { reference: reference.into(), model: "Probe".into(), pins: vec![pin], ..PartSpec::default() };
    let spec = BoardSpec { nets: vec!["NET".into()], parts: vec![part], ..BoardSpec::default() };
    Fabric::new(&spec, loader::make).expect("board")
}

#[test]
fn a_model_is_compiled_loaded_and_survived() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("workspace");
    // inside the workspace's target folder, but a workspace of its own like a user's
    let models = workspace.join("target/loader-test/models");
    let folder = models.join("probe");
    let _ = fs::remove_dir_all(&models);
    fs::create_dir_all(folder.join("src")).expect("folder");
    let manifest = format!(
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[package.metadata.boardsim]\nmodels = [\"Probe\"]\n\
         [lib]\ncrate-type = [\"cdylib\", \"rlib\"]\n[dependencies]\nboard = {{ path = \"{0}/crates/board\" }}\nserde_json = \"1\"\n\
         [workspace]\n[profile.module]\ninherits = \"release\"\npanic = \"unwind\"\nopt-level = 1\n",
        workspace.display()
    );
    fs::write(folder.join("Cargo.toml"), manifest).expect("manifest");
    fs::copy(workspace.join("Cargo.lock"), folder.join("Cargo.lock")).expect("lock file");
    fs::write(folder.join("src/lib.rs"), MODEL).expect("source");

    loader::set_folders(vec![models.clone()]);
    let why = loader::find("Probe").err().expect("nobody may compile yet");
    assert!(why.contains("probe") && why.contains("parts build"), "{why}");
    assert!(loader::find("Nonsense").expect("no error").is_none());

    loader::prepare(["Probe"]);
    assert!(!loader::all_sources()[0].file().is_file(), "nobody may compile yet");
    loader::set_folders(vec![models.clone()]);
    loader::allow_building(true);
    // somebody else can see how far it is
    assert_eq!(loader::progress(), None);
    let compiler = std::thread::spawn(|| loader::prepare(["Resistor", "Probe", "Probe"]));
    let mut seen = None;
    while !compiler.is_finished() {
        seen = loader::progress().or(seen);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    compiler.join().expect("no panic");
    assert_eq!(seen, Some(loader::Progress { done: 0, total: 1, now: "probe".into() }));
    assert!(loader::progress().is_none() && loader::all_sources()[0].file().is_file());
    let (model, _) = loader::find("Probe").unwrap_or_else(|why| panic!("{why}")).expect("the model");
    assert_eq!((model.name, model.roles), ("Probe", &["A"][..]));

    let mut fabric = board("U7");
    fabric.advance_to(500_500);
    assert_eq!(fabric.describe()["parts"]["U7"]["state"]["count"], 500);
    assert_eq!(fabric.describe()["nets"]["NET"]["volts"], 3.3);
    // it breaks down: a finding, a dead part, and the board goes on
    fabric.advance_to(2_000_000);
    assert_eq!(fabric.now(), 2_000_000);
    let finding = fabric.findings().iter().find(|finding| finding.kind == board::Kind::Program).expect("a finding");
    assert!(finding.message.contains("U7") && finding.message.contains("1000 is enough"), "{}", finding.message);
    assert!(fabric.describe()["nets"]["NET"]["volts"].is_null(), "a dead part lets go of its pins");

    assert!(!loader::all_sources()[0].file().starts_with(&models), "every folder in there is a crate for cargo");

    // a file that comes from elsewhere
    let source = &loader::all_sources()[0];
    fs::write(folder.join("src/lib.rs"), format!("{MODEL}// changed\n")).expect("source");
    assert!(!source.file().is_file(), "changed sources ask for another file");
}
