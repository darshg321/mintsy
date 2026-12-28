//! `boards/<name>/board.toml`: which project, which firmware, what is plugged in and how it is wired.
use crate::Changes;
use crate::find::{Found, find};
use crate::saved::Origin;
use anyhow::{Context, Result, bail};
use board::Program;
use library::models;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Whether the copper of the layout is a part of the circuit that runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Physics {
    /// Edges take time, ring and get over to neighbours, supplies sag: what the real board does.
    #[default]
    Real,
    /// Wires without any length.
    Ideal,
}

#[derive(Debug, Clone, Default)]
pub struct Harness {
    pub name: String,
    /// Where the harness file or the project is. A `library` folder there belongs to the board.
    pub folder: PathBuf,
    /// Empty for a board file without a schematic.
    pub schematic: PathBuf,
    pub pcb: PathBuf,
    /// Design variant of the schematic, if not the design as drawn.
    pub variant: Option<String>,
    pub physics: Physics,
    /// It comes from a file that says what is plugged in, not from a bare project.
    pub is_written: bool,
    /// The program of a board with one processor, whichever that is.
    pub firmware: Option<PathBuf>,
    /// By processor.
    pub programs: BTreeMap<String, Program>,
    /// How to make the program of a processor.
    pub builds: BTreeMap<String, String>,
    pub overrides: BTreeMap<String, Override>,
    pub plugs: BTreeMap<String, Plug>,
    pub state: State,
    /// Where the programs came from, by processor.
    pub origins: BTreeMap<String, Origin>,
    /// The board that a project was made from.
    pub from: Option<PathBuf>,
    pub made: String,
    /// What was not found and what was taken instead.
    pub notes: Vec<String>,
}

/// How a board is to be when it is switched on, beyond what is on it and in it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Simulated per real time; as fast as possible is 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    /// What is broken.
    pub faults: Vec<String>,
    /// Part -> setting -> value.
    pub settings: BTreeMap<String, Map<String, Value>>,
    /// Plugs that somebody put in or pulled out.
    pub plugged: BTreeMap<String, bool>,
}

/// Replaces what the library worked out for one part.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Override {
    pub model: Option<String>,
    pub value: Option<String>,
    #[serde(default)]
    pub params: Map<String, Value>,
    /// Pad number -> role name.
    #[serde(default)]
    pub pins: BTreeMap<String, String>,
    pub fitted: Option<bool>,
}

/// A module on the end of some wires.
#[derive(Debug, Clone, Default)]
pub struct Plug {
    pub model: String,
    pub value: String,
    pub params: Map<String, Value>,
    /// Role -> where that wire is soldered. Several ends are one conductor, so it joins them.
    pub wires: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    board: BoardTable,
    /// Keys are references; several may share an entry: `[parts."C6 C7 C8"]`.
    #[serde(default)]
    parts: BTreeMap<String, Override>,
    #[serde(default)]
    plugs: BTreeMap<String, PlugTable>,
    #[serde(default)]
    program: BTreeMap<String, ProgramTable>,
    /// `[set.U11]`: as the command `set` does after the board was switched on.
    #[serde(default)]
    set: BTreeMap<String, Map<String, Value>>,
    /// Only the board file of a project has it.
    project: Option<ProjectTable>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectTable {
    from: String,
    #[serde(default)]
    made: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProgramTable {
    file: String,
    /// The command that makes the file, for whoever does not have it.
    build: Option<String>,
    into: Option<String>,
    #[serde(default)]
    offset: usize,
    over: Option<String>,
    #[serde(default)]
    pins: BTreeMap<String, String>,
    /// Which file this is a copy of, and since when.
    #[serde(default)]
    from: String,
    #[serde(default)]
    loaded: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct BoardTable {
    /// Another harness file or a project to start from; what this file says wins.
    extends: Option<String>,
    faults: Option<Vec<String>>,
    /// Which plugs are in, unlike at the start.
    plugged: Option<BTreeMap<String, bool>>,
    /// Every connector has what fits it, as with a bare project.
    fitting: Option<bool>,
    name: Option<String>,
    schematic: Option<String>,
    pcb: Option<String>,
    variant: Option<String>,
    firmware: Option<String>,
    physics: Option<Physics>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlugTable {
    model: Option<String>,
    value: Option<String>,
    #[serde(default)]
    params: Map<String, Value>,
    wires: Option<BTreeMap<String, Ends>>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Ends {
    One(String),
    Many(Vec<String>),
}

/// The folder of a project with the copy of its drawings.
pub const SOURCE: &str = "source";

impl Harness {
    /// Loads a harness file, any file of a `KiCad` project, or the folder either is in.
    pub fn load(path: &Path) -> Result<Self> {
        Self::load_at(path, 0)
    }
    fn load_at(path: &Path, depth: u32) -> Result<Self> {
        let folder = |file: &Path| file.parent().unwrap_or(Path::new(".")).to_owned();
        let found = find(path)?;
        if depth == 0 {
            // from here on models are asked for, and a board may have some of its own
            let (Found::Harness(file) | Found::Project { pcb: file, .. }) = &found;
            loader::refresh(Some(&folder(file).join("library")));
        }
        match found {
            Found::Harness(path) => Ok(Self { folder: folder(&path), ..Self::read(&path, depth)? }),
            Found::Project { name, schematic, pcb } => Ok(Self { name, folder: folder(&pcb), schematic, pcb, ..Self::default() }),
        }
    }

    pub fn change(&mut self, changes: &Changes) -> Result<()> {
        self.physics = changes.physics.unwrap_or(self.physics);
        for program in &changes.programs {
            self.programs.insert(program.processor.clone(), program.clone());
        }
        for (reference, part) in &changes.parts {
            match part {
                Some(change) => self.overrides.entry(reference.clone()).or_default().take(change.clone()),
                None => _ = self.overrides.remove(reference),
            }
        }
        for (reference, plug) in &changes.plugs {
            match plug {
                Some(plug) => {
                    check_plug(plug).with_context(|| format!("plug {reference}"))?;
                    self.plugs.insert(reference.clone(), plug.clone());
                }
                None => _ = self.plugs.remove(reference),
            }
        }
        Ok(())
    }

    fn read(path: &Path, depth: u32) -> Result<Self> {
        let text = host::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        Self::parse(&text, path, depth).with_context(|| format!("in {}", path.display()))
    }

    fn parse(text: &str, path: &Path, depth: u32) -> Result<Self> {
        let file: File = toml::from_str(text)?;
        let dir = path.parent().unwrap_or(Path::new("."));
        let place = |text: &str| dir.join(expand_home(text));
        let base = match &file.board.extends {
            Some(_) if depth >= 8 => bail!("'extends' goes in circles"),
            Some(other) => Some(Self::load_at(&place(other), depth + 1)?),
            None => None,
        };
        let is_overlay = base.is_some();
        let mut harness = base.unwrap_or_default();
        // whatever fits a bare project is still plugged into it when a file only adds to it
        harness.is_written |= !is_overlay;
        if let Some(fitting) = file.board.fitting {
            harness.is_written = !fitting;
        }
        if let Some(schematic) = &file.board.schematic {
            harness.schematic = place(schematic);
            harness.pcb = harness.schematic.with_extension("kicad_pcb");
        }
        if let Some(pcb) = &file.board.pcb {
            harness.pcb = place(pcb);
        }
        if harness.schematic.as_os_str().is_empty() && harness.pcb.as_os_str().is_empty() {
            bail!("[board] needs a schematic, or a pcb if there is no schematic");
        }
        harness.variant = file.board.variant.or(harness.variant.take());
        harness.physics = file.board.physics.unwrap_or(harness.physics);
        if let Some(firmware) = &file.board.firmware {
            harness.firmware = Some(place(firmware));
        }
        harness.name = file.board.name.unwrap_or_else(|| {
            let is_main = path.file_name().is_some_and(|name| name == "board.toml");
            let parent = dir.file_name().map_or_else(|| stem(path), |name| name.to_string_lossy().into_owned());
            if is_main || !is_overlay { parent } else { format!("{} ({})", harness.name, stem(path)) }
        });
        for (key, change) in file.parts {
            for reference in key.split_whitespace() {
                harness.overrides.entry(reference.to_owned()).or_default().take(change.clone());
            }
        }
        for (reference, table) in file.plugs {
            let plug = harness.plugs.entry(reference.clone()).or_default();
            merge_plug(plug, table).with_context(|| format!("plug {reference}"))?;
        }
        harness.state.faults = file.board.faults.unwrap_or(std::mem::take(&mut harness.state.faults));
        harness.state.plugged = file.board.plugged.unwrap_or(std::mem::take(&mut harness.state.plugged));
        for (part, own) in file.set {
            harness.state.settings.entry(part).or_default().extend(own);
        }
        for (processor, table) in file.program {
            if table.into.is_some() && table.over.is_some() {
                bail!("[program.{processor}]: 'into' and 'over' are two ways to the same end; choose one");
            }
            if table.offset != 0 && table.into.is_none() {
                bail!("[program.{processor}]: 'offset' is a place in the memory that 'into' names");
            }
            let ProgramTable { file, build, into, offset, over, pins, from, loaded } = table;
            if !from.is_empty() {
                harness.origins.insert(processor.clone(), Origin { from, loaded });
            }
            if let Some(build) = build {
                harness.builds.insert(processor.clone(), build);
            }
            let program = Program { processor: processor.clone(), file: place(&file), into, offset, over, pins };
            harness.programs.insert(processor, program);
        }
        if let Some(project) = file.project {
            (harness.from, harness.made) = (Some(place(&project.from)), project.made);
            harness.use_copies(dir);
        }
        Ok(harness)
    }

    /// A project keeps a copy of the drawings it was made from. It is used when they are gone.
    fn use_copies(&mut self, folder: &Path) {
        for path in [&mut self.schematic, &mut self.pcb] {
            let Some(name) = path.file_name() else { continue };
            let copy = folder.join(SOURCE).join(name);
            if !host::fs::exists(&path) && host::fs::is_file(&copy) {
                self.notes.push(format!("{} is not there; this is the copy that the project keeps", path.display()));
                *path = copy;
            }
        }
    }
}

impl Override {
    /// What `change` says counts, the rest stays.
    pub fn take(&mut self, change: Self) {
        self.model = change.model.or(self.model.take());
        self.value = change.value.or(self.value.take());
        self.fitted = change.fitted.or(self.fitted);
        self.params.extend(change.params);
        self.pins.extend(change.pins);
    }
}

fn merge_plug(plug: &mut Plug, table: PlugTable) -> Result<()> {
    if let Some(model) = table.model {
        plug.model = model;
    }
    if let Some(value) = table.value {
        plug.value = value;
    }
    plug.params.extend(table.params);
    if let Some(wires) = table.wires {
        let ends = |ends| match ends {
            Ends::One(end) => vec![end],
            Ends::Many(ends) => ends,
        };
        plug.wires = wires.into_iter().map(|(role, places)| (role, ends(places))).collect();
    }
    check_plug(plug)
}

fn check_plug(plug: &Plug) -> Result<()> {
    let model = match models::need(&plug.model) {
        // also a button, a LED or a resistor that somebody holds to a header with wires
        Ok(model) if !model.processor => model,
        // there is one that cannot be used: that is a finding, and the board runs without it
        Err(_) if loader::promised(&plug.model) => return Ok(()),
        _ => bail!("'{}' is nothing that can be plugged in; `plugs` lists what there is", plug.model),
    };
    if let Some(role) = plug.wires.keys().find(|role| !model.roles.is_empty() && !model.roles.contains(&role.as_str())) {
        bail!("{} has no wire {role}. It has: {}", model.name, model.roles.join(", "));
    }
    Ok(())
}

fn stem(path: &Path) -> String {
    path.file_stem().map_or_default(|stem| stem.to_string_lossy().into_owned())
}

/// "~" at the start of a path is the home folder.
pub fn expand_home(text: &str) -> PathBuf {
    match (text.strip_prefix("~/"), host::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: &str = r#"
        [board]
        schematic = "~/x/A.kicad_sch"
        firmware = "fw.hex"
        [parts."C1 C2"]
        params = { volts_max = 6.3 }
        [plugs.ESC1]
        model = "Esc4in1"
        params = { kv = 7000 }
        wires = { GND = "J2.1", VBAT = ["J2.2", "BAT1.POS"] }
    "#;

    #[test]
    fn reads_the_documented_format() {
        linked::register();
        let harness = Harness::parse(MAIN, Path::new("/boards/demo/board.toml"), 0).unwrap();
        assert_eq!(harness.name, "demo");
        assert_eq!(harness.schematic, std::env::home_dir().unwrap().join("x/A.kicad_sch"));
        assert_eq!(harness.pcb.extension().unwrap(), "kicad_pcb");
        assert_eq!(harness.firmware.as_deref(), Some(Path::new("/boards/demo/fw.hex")));
        assert_eq!(harness.overrides["C2"].params["volts_max"], 6.3);
        assert_eq!(harness.plugs["ESC1"].wires["VBAT"], ["J2.2", "BAT1.POS"]);
    }

    #[test]
    fn reads_programs() {
        let text = "[board]\nschematic = \"a.kicad_sch\"\n[program.U2]\nfile = \"top.bin\"\ninto = \"U4\"\noffset = 0x10000\n\
                    [program.U3]\nfile = \"/x/y.bin\"\nover = \"U6\"\npins = { cs = \"ADBUS3\" }";
        let harness = Harness::parse(text, Path::new("/boards/demo/board.toml"), 0).unwrap();
        let (first, second) = (&harness.programs["U2"], &harness.programs["U3"]);
        assert_eq!((first.file.as_path(), first.offset), (Path::new("/boards/demo/top.bin"), 0x10000));
        assert_eq!((first.processor.as_str(), first.into.as_deref(), &first.over), ("U2", Some("U4"), &None));
        assert_eq!((second.over.as_deref(), second.pins["cs"].as_str()), (Some("U6"), "ADBUS3"));
    }

    #[test]
    fn explains_mistakes() {
        linked::register();
        let parse = |text: &str| format!("{:#}", Harness::parse(text, Path::new("board.toml"), 0).unwrap_err());
        assert!(parse("[board]").contains("needs a schematic"));
        let only_board = Harness::parse("[board]\npcb = \"a.kicad_pcb\"", Path::new("/x/board.toml"), 0).unwrap();
        assert_eq!((only_board.pcb.as_path(), only_board.schematic.as_os_str().len()), (Path::new("/x/a.kicad_pcb"), 0));
        assert!(parse("[board]\nschematic = \"a\"\n[plugs.X]\nmodel = \"Toaster\"").contains("nothing that can be plugged in"));
        assert!(parse(&MAIN.replace("GND = ", "GROUND = ")).contains("has no wire GROUND"));
        assert!(parse(&MAIN.replace("wires = ", "wire = ")).contains("unknown field `wire`"));
        let program = |text: &str| parse(&format!("{MAIN}\n[program.U2]\nfile = \"top.bin\"\n{text}"));
        assert!(program("into = \"U4\"\nover = \"U6\"").contains("choose one"));
        assert!(program("offset = 16").contains("'into'"));
    }
}
