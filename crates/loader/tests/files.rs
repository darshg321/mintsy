//! Models as files: compiled, loaded, used on a board, changed while the program runs, refused when they do not fit, and dead
//! instead of deadly when they panic. One test, because it starts a compiler and the loader has one memory for the program.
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
fn count(fabric: &mut Fabric, until: u64) -> u64 {
    fabric.advance_to(until);
    fabric.describe()["parts"]["U7"]["state"]["count"].as_u64().expect("a count")
}

/// A crate as a user writes it: exactly like those of the library, and in no workspace.
fn write(models: &Path, name: &str, more: &str, source: &str) {
    let folder = models.join(name);
    fs::create_dir_all(folder.join("src")).expect("folder");
    let manifest = format!(
        "[package]\nname = \"{name}\"\nversion.workspace = true\nedition.workspace = true\n[package.metadata.boardsim]\n{more}\n\
         [lib]\ncrate-type = [\"cdylib\", \"rlib\"]\n[dependencies]\nboard.workspace = true\nserde_json.workspace = true\n",
    );
    fs::write(folder.join("Cargo.toml"), manifest).expect("manifest");
    fs::write(folder.join("src/lib.rs"), source).expect("source");
}
/// What somebody on another thread sees meanwhile.
fn from_elsewhere() -> Option<loader::Progress> {
    let builder = std::thread::spawn(build);
    let mut seen = None;
    while !builder.is_finished() {
        seen = loader::progress().or(seen);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    builder.join().expect("no panic");
    assert_eq!(loader::progress(), None, "it is over");
    seen
}
/// Everything that has not been built, and what the watcher saw.
fn build() -> (Vec<loader::Built>, Vec<String>) {
    let mut seen = Vec::new();
    let built = loader::build(&loader::all_sources(), &mut |progress| {
        seen.push(format!("{} {}/{}", progress.now, progress.done, progress.total));
    });
    loader::refresh(None);
    (built, seen)
}

#[test]
fn a_model_is_compiled_loaded_and_survived() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("workspace");
    let library = workspace.join("target/loader-test/library");
    let models = library.join("models");
    let _ = fs::remove_dir_all(&models);
    let _ = fs::remove_dir_all(library.join(".built").join(board::FINGERPRINT));
    write(&models, "probe", "models = [\"Probe\"]", MODEL);

    loader::set_folders(vec![models.clone()]);
    let why = loader::find("Probe").err().expect("nobody has compiled it");
    assert!(why.contains("probe") && why.contains("parts build"), "{why}");
    assert_eq!(loader::unbuilt().len(), 1);
    assert!(loader::find("Nonsense").expect("no error").is_none());

    // another crate with a mistake and one that wants to be optimised as a whole do not get in the way
    write(&models, "wrong", "models = [\"Wrong\"]", "\nfn main( {}\n");
    write(&models, "whole", "models = [\"Whole\"]\nlto = \"thin\"", &MODEL.replace("\"Probe\"", "\"Whole\""));
    loader::refresh(None);
    let (built, seen) = build();
    let result = |name: &str| built.iter().find(|built| built.name == name).map(|built| &built.result).expect("a result");
    for name in ["probe", "whole"] {
        assert!(result(name).is_ok(), "{name}: {:?}", result(name));
    }
    let error = result("wrong").as_ref().expect_err("a mistake");
    assert_eq!(
        (error.mistakes[0].file.as_path(), error.mistakes[0].line),
        (models.join("wrong/src/lib.rs").as_path(), 2),
        "{error}"
    );
    assert!(error.output.contains("-->") && error.message.contains("wrong"), "{error}");
    assert!(seen.iter().any(|seen| seen == "probe 1/3") && seen.last().is_some_and(|seen| seen == "whole 2/3"), "{seen:?}");
    fs::remove_dir_all(models.join("wrong")).expect("removed");
    loader::refresh(None);
    assert!(build().0.iter().all(|built| !built.new && built.result.is_ok()), "all is built");

    let (model, _) = loader::find("Probe").unwrap_or_else(|why| panic!("{why}")).expect("the model");
    assert_eq!((model.name, model.roles), ("Probe", &["A"][..]));
    assert!(loader::find("Whole").expect("no error").is_some());

    let mut fabric = board("U7");
    assert_eq!(count(&mut fabric, 500_500), 500);
    assert_eq!(fabric.describe()["nets"]["NET"]["volts"], 3.3);

    // changed: nothing is used that does not fit the sources, and then the new one, by new boards only
    fs::write(models.join("probe/src/lib.rs"), MODEL.replace("+= 1;", "+= 2;")).expect("source");
    loader::refresh(None);
    let why = loader::find("Probe").err().expect("its sources are newer");
    assert!(why.contains("changed"), "{why}");
    let seen = from_elsewhere().expect("progress");
    assert_eq!((seen.total, seen.done <= 1), (1, true), "{seen:?}");
    assert!(loader::all_sources().iter().all(|source| source.file().is_file()));
    loader::find("Probe").unwrap_or_else(|why| panic!("{why}")).expect("the model");
    assert_eq!(count(&mut board("U7"), 100_500), 200);
    assert_eq!(count(&mut fabric, 600_500), 600);

    // it breaks down: a finding, a dead part, and the board goes on
    fabric.advance_to(2_000_000);
    assert_eq!(fabric.now(), 2_000_000);
    let finding = fabric.findings().iter().find(|finding| finding.kind == board::Kind::Program).expect("a finding");
    assert!(finding.message.contains("U7") && finding.message.contains("1000 is enough"), "{}", finding.message);
    assert!(fabric.describe()["nets"]["NET"]["volts"].is_null(), "a dead part lets go of its pins");
    assert!(!loader::all_sources()[0].file().starts_with(&models), "every folder in there is a crate for cargo");
}
