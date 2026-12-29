//! Keeps a running board in its project: what was set, plugged in and programmed, what its memories hold, what it did.
//!
//! State and memories are looked at every now and then while the board runs, after every command, and at the end. The disk has a
//! thread of its own, so the board never waits for it. Whoever kills the program loses the last seconds and nothing else.
use crate::commands::{is_good, listed, over};
use crate::contents::sum;
use crate::pieces::{self, Piece};
use crate::session::seconds;
use crate::world::World;
use board::Severity;
use host::time::{Duration, Instant};
use kicad::{Harness, Loaded, Origin, State};
use project::{IMAGE, Lock, Project, RAW, Run, Writer};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Between two looks at the memories, on the clock on the wall. Reading 16 MB takes about two milliseconds.
const MEMORIES_EVERY: Duration = Duration::from_secs(4);
/// Between two looks at the state and what the board has done.
const STATE_EVERY: Duration = Duration::from_secs(1);
/// The setting with which a card writes its contents to a file, and the parameter with which it starts from one.
const CARD_SAVE: &str = "save";
const CARD_IMAGE: &str = "image";

pub struct Keeper {
    pub project: Project,
    _lock: Lock,
    disk: Writer,
    /// `state.toml` as it was last written.
    state: String,
    /// Each memory as it was last written, as a sum of its bytes, or how much was written to a card.
    memories: BTreeMap<String, u64>,
    run: Run,
    run_file: PathBuf,
    written_run: Run,
    /// Files of the serial ports, and how much of them is written.
    logs: BTreeMap<String, (PathBuf, u64)>,
    looked: Instant,
    looked_at_memories: Instant,
    /// What went wrong at the start.
    pub notes: Vec<String>,
}

/// The folders of the user's own library that a board uses: its entries, and the crates that simulate them. Each with the library it is in.
fn own_parts(loaded: &Loaded) -> Vec<(PathBuf, PathBuf)> {
    let mut libraries = loader::user_folders();
    libraries.extend(loader::user_folders().iter().filter_map(|folder| host::fs::canonicalize(folder).ok()));
    let place = |folder: &Path| {
        let library = libraries.iter().find(|library| folder.starts_with(library))?;
        Some((library.clone(), folder.strip_prefix(library).ok()?.to_owned()))
    };
    let modules = loaded.spec.parts.iter().filter(|part| part.external).filter_map(|part| loaded.library.of_model(&part.model));
    let entries = loaded.coverage.iter().map(|part| part.entry.as_str()).chain(modules.map(|entry| entry.id.as_str()));
    let heads: BTreeMap<&Path, &library::Head> = entries
        .filter_map(|id| loaded.library.head(id).filter(|head| head.user))
        .filter_map(|head| Some((head.path.parent()?, head)))
        .collect();
    let mut used: Vec<(PathBuf, PathBuf)> = heads.keys().filter_map(|folder| place(folder)).collect();
    let models: Vec<&str> = loaded.spec.parts.iter().map(|part| part.model.as_str()).collect();
    let is_used = |source: &loader::Source| source.models.iter().any(|model| models.contains(&model.as_str()));
    let crates = loader::all_sources().into_iter().filter(|source| place(&source.folder).is_some() && is_used(source));
    for folder in crates.flat_map(|source| source.with_what_it_uses()) {
        used.extend(place(&folder).filter(|place| !used.contains(place)));
    }
    used
}

impl Keeper {
    pub fn new(project: Project, lock: Lock) -> Self {
        let run = Run { when: project::now(), ..Run::default() };
        let (now, state, run_file) = (Instant::now(), String::new(), project.run_file(&run.when));
        Self {
            project,
            _lock: lock,
            disk: Writer::new(),
            state,
            memories: BTreeMap::new(),
            run,
            run_file,
            written_run: Run::default(),
            logs: BTreeMap::new(),
            looked: now,
            looked_at_memories: now,
            notes: Vec::new(),
        }
    }
    /// Why something could not be written.
    pub fn trouble(&self) -> Option<String> {
        self.disk.trouble()
    }
    /// The memory of a part starts anew.
    pub fn forget(&mut self, part: &str) -> Result<(), String> {
        self.memories.remove(part);
        self.project.forget_memory(Some(part))
    }
    pub fn flush(&self) {
        self.disk.flush();
    }

    /// Puts new plugs and programs into the board file of the project, with copies of the programs.
    pub fn adopt(&mut self, changes: &kicad::Changes, running: &[board::Program]) -> Result<(), String> {
        let text = |error| format!("{error:#}");
        let mut harness = self.project.harness()?;
        let before = harness.to_text(self.project.folder()).map_err(text)?;
        harness.change(changes).map_err(text)?;
        // the program of the only processor may have come without its name
        for program in running {
            harness.programs.entry(program.processor.clone()).or_insert_with(|| program.clone());
        }
        if !running.is_empty() {
            harness.firmware = None;
        }
        let folder = self.project.folder().to_owned();
        for program in
            harness.programs.values_mut().filter(|program| !program.file.starts_with(&folder) && host::fs::is_file(&program.file))
        {
            let from = program.file.clone();
            let pieces = pieces::gather(&[from.to_string_lossy().into_owned()]).unwrap_or_default();
            program.file = keep_program(&self.project, &program.processor, &from, &pieces)?;
            let origin = Origin { from: from.display().to_string(), loaded: project::now() };
            harness.origins.insert(program.processor.clone(), origin);
        }
        let used: Vec<PathBuf> = harness.programs.values().map(|program| program.file.clone()).collect();
        if harness.to_text(&folder).map_err(text)? != before {
            self.project.write_harness(&harness)?;
            self.project.clear_programs(&used);
        }
        Ok(())
    }

    /// Copies of the user's own parts follow what he has changed in his library. Before the board is built.
    pub fn refresh_parts(&mut self) {
        match self.project.refresh_parts() {
            Ok(copies) => {
                let source = |folder: &PathBuf| loader::Source::at(folder);
                for (own, original) in copies.iter().filter_map(|(from, own)| Some((source(own)?, source(from)?))) {
                    own.take_from(&original);
                }
            }
            Err(why) => self.notes.push(format!("the parts of your library were not copied into the project: {why}")),
        }
    }
    /// What the board uses of the user's own library goes into the project, which is complete with it.
    pub fn keep_parts(&mut self, loaded: &Loaded) {
        let used = own_parts(loaded);
        if used.is_empty() {
            return;
        }
        match self.project.keep_parts(&used) {
            Ok(()) => self.refresh_parts(), // with what was compiled
            Err(why) => self.notes.push(format!("the parts of your library were not copied into the project: {why}")),
        }
    }

    /// Programs whose file has been made anew since it was copied. On a bench a build does not change the board either.
    pub fn outdated(harness: &Harness) -> Vec<String> {
        let changed = |(processor, origin): (&String, &Origin)| {
            let copy = &harness.programs.get(processor)?.file;
            let from = crate::file::expand(&origin.from);
            let is_same = match (contents(&from), project::disk::read(copy)) {
                (Some(new), Some(old)) => new == old,
                _ => true,
            };
            (!is_same).then(|| {
                format!(
                    "{processor} runs {} as it was at {}; the file has changed since, and `program {processor} {0}` loads it",
                    origin.from, origin.loaded
                )
            })
        };
        harness.origins.iter().filter_map(changed).collect()
    }
}

/// A program in several files is one in the project: what lies beside it there is not copied along.
fn keep_program(project: &Project, processor: &str, from: &Path, pieces: &[Piece]) -> Result<PathBuf, String> {
    if pieces.is_empty() {
        return project.keep_program(processor, from);
    }
    let image = write_image(processor, pieces)?;
    let copy = project.keep_program(processor, &image);
    let _ = host::fs::remove_file(image);
    copy
}
fn write_image(processor: &str, pieces: &[Piece]) -> Result<PathBuf, String> {
    let folder = host::temp_dir().join(format!("boardsim-image-{}-{}", host::process_id(), project::plain(processor)));
    let image = folder.join(pieces::name(pieces));
    let failed = |error: std::io::Error| format!("{}: {error}", image.display());
    host::fs::create_dir_all(&folder).map_err(failed)?;
    host::fs::write(&image, pieces::image(pieces)).map_err(failed)?;
    Ok(image)
}
/// A program as it would be copied into the project.
fn contents(file: &Path) -> Option<Vec<u8>> {
    let pieces = pieces::gather(&[file.to_string_lossy().into_owned()]).unwrap_or_default();
    if pieces.is_empty() { project::disk::read(file) } else { Some(pieces::image(&pieces)) }
}

impl World {
    /// Makes one file of several, in the project if there is one.
    pub fn keep_image(&self, processor: &str, pieces: &[Piece]) -> Result<PathBuf, String> {
        let project = self.keeper.as_ref().map(|keeper| &keeper.project);
        project.map_or_else(|| write_image(processor, pieces), |project| keep_program(project, processor, Path::new(""), pieces))
    }
}

/// What memories hold at the start instead of what the board file puts into them.
#[derive(Debug, Clone, Default)]
pub struct Memories(pub BTreeMap<String, PathBuf>);

impl Memories {
    fn raw(&self, part: &str) -> Option<&PathBuf> {
        self.0.get(part).filter(|file| file.extension().is_some_and(|own| own == RAW))
    }
    /// Before the board is built: programs that are in a memory already are not written into it again, and cards start from
    /// their image.
    pub fn prepare(&self, spec: &mut board::BoardSpec, programs: &mut Vec<board::Program>, blank: bool) {
        programs.retain(|program| program.into.as_ref().is_none_or(|chip| self.raw(chip).is_none()));
        for processor in spec.processors.iter().filter(|_| !blank) {
            let Some(file) = self.raw(processor).cloned() else { continue };
            // one that is loaded from outside after power-on has no memory of its own
            match programs.iter_mut().find(|program| program.processor == *processor) {
                Some(program) if program.into.is_none() && program.over.is_none() => program.file = file,
                Some(_) => {}
                None => programs.push(board::Program { processor: processor.clone(), file, ..board::Program::default() }),
            }
        }
        for part in &mut spec.parts {
            if let Some(file) = self.0.get(&part.reference).filter(|file| file.extension().is_some_and(|own| own == IMAGE)) {
                part.params.insert(CARD_IMAGE.into(), json!(file));
            }
        }
    }
    /// Before the first moment of the board.
    pub fn fill(&self, board: &mut board::Fabric) {
        for (part, file) in &self.0 {
            let (Some(old), Some(contents)) = (project::disk::read(file), board.contents(part)) else { continue };
            let count = old.len().min(contents.len());
            contents[..count].copy_from_slice(&old[..count]);
        }
    }
}

impl World {
    /// What the user has set, in the form of the project's file.
    pub(crate) fn state(&self) -> State {
        let mut settings: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
        for ((part, key), value) in &self.settings {
            settings.entry(part.clone()).or_default().insert(key.clone(), value.clone());
        }
        // what somebody pulled out has gone for good when something else took its place
        let plugged =
            self.plugged.iter().filter(|(plug, _)| self.is_plug(plug)).map(|(plug, into)| (plug.clone(), *into)).collect();
        State {
            speed: self.speed_is_chosen.then(|| self.speed.unwrap_or(0.0)),
            faults: self.plan.changes.faults.clone(),
            settings,
            plugged,
            written: self.written.clone(),
        }
    }

    /// Saves what is due. `all`: everything that has changed, whenever it was looked at last.
    pub fn keep(&mut self, all: bool) {
        let Some(mut keeper) = self.keeper.take() else { return };
        if all || keeper.looked.elapsed() >= STATE_EVERY {
            keeper.looked = Instant::now();
            self.keep_state(&mut keeper);
            self.keep_run(&mut keeper);
            self.keep_logs(&mut keeper);
        }
        if all || keeper.looked_at_memories.elapsed() >= MEMORIES_EVERY {
            keeper.looked_at_memories = Instant::now();
            self.keep_memories(&mut keeper);
        }
        self.keeper = Some(keeper);
    }
    /// The same, and waits until it is on the disk.
    pub fn keep_now(&mut self) {
        self.keep(true);
        if let Some(keeper) = &self.keeper {
            keeper.flush();
        }
    }

    fn keep_state(&self, keeper: &mut Keeper) {
        let Ok(text) = self.state().to_text() else { return };
        if text != keeper.state {
            keeper.disk.write(keeper.project.state_file(), text.clone().into_bytes());
            keeper.state = text;
        }
    }

    fn keep_memories(&mut self, keeper: &mut Keeper) {
        let blank = self.plan.blank;
        let processors = self.loaded.spec.processors.clone();
        for index in 0..self.loaded.spec.parts.len() {
            let part = self.loaded.spec.parts[index].reference.clone();
            let is_processor = processors.contains(&part);
            // a chip that was left without its program for once keeps the old one in the project
            if is_processor && blank {
                continue;
            }
            let held =
                if is_processor { self.machine.flash(&part) } else { self.machine.board().contents(&part).map(|all| &all[..]) };
            if let Some(contents) = held {
                let now = sum(contents);
                if keeper.memories.insert(part.clone(), now) != Some(now) {
                    keeper.disk.write(keeper.project.memory_file(&part, RAW), contents.to_vec());
                }
                continue;
            }
            if self.machine.board().settings(&part).iter().any(|setting| setting.key == CARD_SAVE) {
                let written = self.machine.board().state(&part)["blocks_written"].as_u64().unwrap_or(0);
                if keeper.memories.insert(part.clone(), written).unwrap_or(0) != written {
                    let file = keeper.project.memory_file(&part, IMAGE);
                    let folder = file.parent().map(host::fs::create_dir_all);
                    let saved = self.machine.board().set(&part, CARD_SAVE, &json!(file));
                    if let (Err(why), _) | (_, Some(Err(why))) =
                        (saved, folder.map(|made| made.map_err(|error| error.to_string())))
                    {
                        keeper.notes.push(why);
                    }
                }
            }
        }
    }

    fn keep_run(&mut self, keeper: &mut Keeper) {
        let time = seconds(self.now());
        if time == 0.0 {
            return; // it has not run yet
        }
        let findings = self.findings();
        let open = || findings.iter().filter(|f| f.is_open() && f.cause.is_none());
        let count = |wanted: Severity| open().filter(|f| f.severity == wanted).count();
        let shown = listed(&findings, false);
        let sentence =
            |f: &Value| format!("{}: {}", f["severity"].as_str().unwrap_or_default(), f["message"].as_str().unwrap_or_default());
        let was = |f: &Value| format!("until {} s: {}", f["until"], f["message"].as_str().unwrap_or_default());
        let supplies = self.supplies();
        let meter = self.machine.board().meter();
        let watts: f64 = supplies.iter().filter_map(|part| Some(meter.read(part)?.watts.min(0.0).abs())).sum();
        let of = |way: &board::Program| self.written_by_another(&way.processor).unwrap_or_else(|| way.file.display().to_string());
        let programs = self.ways.iter().map(|way| format!("{}: {}", way.processor, of(way))).collect();
        let run = Run {
            when: keeper.run.when.clone(),
            seconds: time,
            state: if is_good(&findings) { "good" } else { "problems" }.into(),
            errors: count(Severity::Error),
            warnings: count(Severity::Warning),
            watts: (watts * 1e3).round() / 1e3,
            programs,
            findings: shown.iter().map(sentence).chain(over(&findings, false).iter().map(was)).collect(),
        };
        if run != keeper.written_run
            && let Ok(text) = toml::to_string(&run)
        {
            keeper.disk.write(keeper.run_file.clone(), text.into_bytes());
            keeper.written_run = run;
        }
    }

    fn keep_logs(&mut self, keeper: &mut Keeper) {
        for port in self.terminals.all() {
            let written = keeper.logs.get(&port.name).map_or(0, |(_, written)| *written);
            // it starts again from nothing with the board
            let written = if port.received < written { 0 } else { written };
            let fresh = port.after(written);
            if fresh.is_empty() {
                continue;
            }
            if !keeper.logs.contains_key(&port.name) {
                let Ok(base) = keeper.project.record("serial", std::slice::from_ref(&port.name), 0.0, "log") else { continue };
                keeper.logs.insert(port.name.clone(), (project::with_ending(&base, "log"), 0));
            }
            let Some((file, done)) = keeper.logs.get_mut(&port.name) else { continue };
            keeper.disk.append(file.clone(), fresh.to_vec());
            *done = port.received;
        }
    }

    /// Where a recording goes that nobody has named a file for: the file for people with this ending, and beside it all of the
    /// result. `None` without a project, or when nothing is to be kept.
    pub fn recording(
        &self,
        args: &crate::Args,
        kind: &str,
        nets: &[String],
        seconds: f64,
        ending: &str,
    ) -> Result<Option<PathBuf>, String> {
        let keeps = args.text("file").is_none() && args.value("keep") != Some(&Value::Bool(false));
        let Some(keeper) = self.keeper.as_ref().filter(|_| keeps) else { return Ok(None) };
        keeper.project.record(kind, nets, seconds, ending).map(Some)
    }
}

/// Keeps all of a result beside the file for people.
pub fn keep_result(base: &Path, all: &Value) -> Result<(), String> {
    project::disk::write(&project::with_ending(base, "json"), all.to_string().as_bytes())
}
