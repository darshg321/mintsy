//! `KiCad` project in, `BoardSpec` out: netlist import, part identification, copper check, harness and faults.
//! See DESIGN.md.
#![cfg_attr(test, allow(clippy::unwrap_used))]
mod arrow;
mod bridges;
mod checks;
mod copper;
mod drawing;
mod faults;
mod find;
mod fits;
mod font;
mod geometry;
mod hands;
mod harness;
mod identify;
pub mod inside;
pub mod layout;
mod names;
mod netlist;
mod pairs;
mod pcb;
mod pinout;
#[cfg(test)]
mod pinout_tests;
mod plugin;
mod saved;
mod sch;
mod sexpr;
pub mod shape;
pub mod sheets;
mod union;
mod values;
mod wiring;

pub use bridges::JUMPER_PADS;
pub use copper::CopperReport;
pub use drawing::{Drawing, Mark, NetCopper, PadDrawing, PartDrawing, Side, draw};
pub use hands::each;
pub use harness::{Harness, Override, Physics, Plug, SOURCE, State, expand_home};
pub use identify::{Coverage, Status, is_dnp};
pub use inside::Placed;
pub use library::{Entry, Head, Kind, Library};
pub use netlist::{Component, Netlist, Pin};
pub use saved::Origin;
pub use sheets::{Schematic, draw_schematic};
pub use union::Union;

use anyhow::{Context, Result, bail};
use board::{BoardSpec, Finding, PartSpec, Program, Severity};
use identify::Identified;
use library::models;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wiring::Wiring;

/// Where the connections come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    /// What was drawn.
    #[default]
    Schematic,
    /// What was routed.
    Copper,
}

/// Everything known about a board before it is switched on.
#[derive(Debug)]
pub struct Loaded {
    pub spec: BoardSpec,
    /// What the processors of `spec` run, and how it gets there.
    pub programs: Vec<Program>,
    /// One entry per component of the schematic: what simulates it, or why nothing does.
    pub coverage: Vec<Coverage>,
    /// Copper against schematic. Independent of `Source` and of injected faults.
    pub copper: CopperReport,
    /// Net names that vanished because a fault, a short or a cable joined them to another net: old name -> the
    /// name in `spec.nets`.
    pub merged_nets: BTreeMap<String, String>,
    /// Mistakes visible without simulating, with the injected faults in place.
    pub checks: Vec<Finding>,
    /// What is missing in the project's files, or was not understood.
    pub notes: Vec<String>,
    pub schematic: PathBuf,
    /// The design variant of the schematic, if not the design as drawn.
    pub variant: Option<String>,
    pub pcb: PathBuf,
    /// Whether the copper is a part of the circuit that runs.
    pub physics: Physics,
    /// Where each plug-in sits: the connectors on the board, the one with most of its contacts first.
    pub sits_at: BTreeMap<String, Vec<String>>,
    /// Parts of modules and where they sit there, for `Drawing::add_inner`.
    pub inner: Vec<Placed>,
    /// What was said about parts that the drawings do not say.
    pub told: BTreeMap<String, Override>,
    /// Everything known about parts, with the user's own entries.
    pub library: Arc<Library>,
}

/// How much of a board is simulated. Holes and unfitted parts do not count.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Summary {
    pub parts: usize,
    pub parts_modelled: usize,
    /// Without resistors, capacitors, connectors and the like.
    pub chips: usize,
    pub chips_modelled: usize,
}

impl Loaded {
    pub fn summary(&self) -> Summary {
        let mut summary = Summary::default();
        for part in &self.coverage {
            if matches!(part.status, Status::Mechanical | Status::NotFitted) {
                continue;
            }
            let modelled = usize::from(part.status != Status::Unmodelled);
            summary.parts += 1;
            summary.parts_modelled += modelled;
            if part.kind == Kind::Chip {
                summary.chips += 1;
                summary.chips_modelled += modelled;
            }
        }
        summary
    }
}

/// What is different from the board file, or takes its place.
#[derive(Debug, Clone, Default)]
pub struct Changes {
    /// Applied in this order. The syntax is in DESIGN.md.
    pub faults: Vec<String>,
    /// Programs for these processors, instead of what the board file gives them.
    pub programs: Vec<Program>,
    /// Modules by reference: plugged in, or `None` for one that is taken out.
    pub plugs: BTreeMap<String, Option<Plug>>,
    /// What parts are, beyond what the drawings say; `None` for as they are drawn.
    pub parts: BTreeMap<String, Option<Override>>,
    /// With the copper of the layout or without it.
    pub physics: Option<Physics>,
}

/// Loads a harness file (`boards/x/board.toml`), any file of a `KiCad` project, or the folder either is in, and applies `faults`.
/// A project may have only a schematic or only a board.
pub fn load_board(path: &Path, source: Source, faults: &[String]) -> Result<Loaded> {
    load_with(path, source, &Changes { faults: faults.to_vec(), ..Changes::default() })
}

/// The file that says which board is at this path: a board file, or the schematic or board of a `KiCad` project.
pub fn board_file(path: &Path) -> Result<PathBuf> {
    let file = match find::find(path)? {
        find::Found::Harness(file) => file,
        find::Found::Project { schematic, pcb, .. } => {
            if host::fs::is_file(&schematic) {
                schematic
            } else {
                pcb
            }
        }
    };
    host::fs::canonicalize(&file).with_context(|| format!("cannot read {}", file.display()))
}

pub fn load_with(path: &Path, source: Source, changes: &Changes) -> Result<Loaded> {
    let mut harness = Harness::load(path)?;
    harness.change(changes)?;
    let faults = &changes.faults;
    // the board file is ten times as large as the rest, so it is read meanwhile
    let (board, drawn) = host::thread::scope(|scope| {
        let board = scope.spawn(|| read_board(&harness.pcb));
        // a project may have no schematic; one that board.toml names has to be there
        let has_schematic =
            host::fs::is_file(&harness.schematic) || (harness.is_written && !harness.schematic.as_os_str().is_empty());
        let drawn = has_schematic.then(|| Netlist::load_variant(&harness.schematic, harness.variant.as_deref())).transpose();
        let drawn = drawn.and_then(|netlist| Ok((netlist, open_library(&harness)?)));
        (board.join(), drawn)
    });
    let (netlist, library) = drawn?;
    let mut board = board.map_err(|_| anyhow::anyhow!("the board file could not be read: this is a mistake in BoardSim"))??;
    let mut netlist = match (netlist, &board) {
        (Some(netlist), _) => netlist,
        (None, Some((pcb, _))) => pcb.netlist(),
        (None, None) => bail!("{} does not exist", harness.schematic.display()),
    };
    let mut notes = [&harness.notes[..], &netlist.notes].concat();
    notes.extend(library.problems().map(|problem| format!("an entry of the parts library cannot be used: {problem}")));

    let (copper, routed) = if let Some((pcb, islands)) = &mut board {
        bridges::settle(&library, &mut netlist, pcb, islands);
        pcb.mark(&mut netlist);
        let report = copper::compare(&netlist, pcb, islands);
        let routed = (source == Source::Copper).then(|| copper::as_routed(&netlist, pcb, islands));
        (report, routed)
    } else if source == Source::Copper {
        bail!("cannot simulate the copper: {} does not exist", harness.pcb.display());
    } else {
        (CopperReport::default(), None)
    };
    let (netlist, aliases) = routed.unwrap_or((netlist, BTreeMap::new()));

    let mut built = build(&library, &harness, netlist, aliases, faults)?;
    find_test_points(&mut built, board.as_ref().map_or(&[], |(pcb, _)| &pcb.pads));
    drop_missing_programs(&mut built, &harness.builds);
    built.spec.name = harness.name;
    Ok(Loaded {
        spec: built.spec,
        programs: built.programs,
        coverage: built.coverage,
        copper,
        merged_nets: built.merged_nets,
        sits_at: built.sits_at,
        inner: built.inner,
        told: harness.overrides,
        checks: built.checks,
        notes,
        schematic: harness.schematic,
        variant: harness.variant,
        pcb: harness.pcb,
        physics: harness.physics,
        library,
    })
}

/// The parts of a board as their symbols describe them, for somebody who wants to add one to the library.
pub fn components(path: &Path) -> Result<Vec<Component>> {
    let harness = Harness::load(path)?;
    if host::fs::is_file(&harness.schematic) {
        let mut netlist = Netlist::load_variant(&harness.schematic, harness.variant.as_deref())?;
        if host::fs::is_file(&harness.pcb) {
            pcb::Pcb::load(&harness.pcb)?.mark(&mut netlist);
        }
        return Ok(netlist.components);
    }
    Ok(pcb::Pcb::load(&harness.pcb)?.netlist().components)
}

/// A board file and which of its copper is joined, if there is one.
fn read_board(path: &Path) -> Result<Option<(pcb::Pcb, copper::Islands)>> {
    if !host::fs::is_file(path) {
        return Ok(None);
    }
    let pcb = pcb::Pcb::load(path)?;
    let islands = copper::Islands::find(&pcb);
    Ok(Some((pcb, islands)))
}

/// Footprints that are only on the board are mostly test points. A net that goes to one of them goes somewhere.
fn find_test_points(built: &mut Built, pads: &[pcb::Pad]) {
    let drawn: BTreeSet<&str> = built.coverage.iter().map(|part| part.reference.as_str()).collect();
    for check in built.checks.iter_mut().filter(|check| check.message.ends_with(checks::NOWHERE)) {
        let on_net = |pad: &&pcb::Pad| pad.net.is_some() && pad.net.as_ref() == check.nets.first();
        let extra = pads.iter().filter(on_net).find(|pad| !drawn.contains(pad.reference.as_str()));
        if let Some(pad) = extra {
            check.severity = Severity::Info;
            check.message = check.message.replace(checks::NOWHERE, &format!("it goes to the pad {} on the board", pad.reference));
        }
    }
}

/// The library of the program, the user's own parts, those that lie beside the drawings (or their copy when these are gone), and
/// those of the project.
fn open_library(harness: &Harness) -> Result<Arc<Library>> {
    let library = |folder: &Path| Some(folder.join("library")).filter(|own| host::fs::is_dir(own));
    let drawings = harness.from.as_ref().and_then(|from| library(from.parent()?));
    let drawings = drawings.or_else(|| library(&harness.folder.join(SOURCE)));
    let own = drawings.into_iter().chain(library(&harness.folder));
    let mut folders = Library::users(None);
    folders.extend(own.map(|folder| library::Shelf { folder, user: true, index: false }));
    Library::open(&folders).map(Arc::new).map_err(|why| anyhow::anyhow!(why)).context("part library")
}

#[derive(Debug, Default)]
struct Built {
    spec: BoardSpec,
    programs: Vec<Program>,
    coverage: Vec<Coverage>,
    checks: Vec<Finding>,
    merged_nets: BTreeMap<String, String>,
    sits_at: BTreeMap<String, Vec<String>>,
    inner: Vec<Placed>,
}

fn build(
    library: &Library,
    harness: &Harness,
    netlist: Netlist,
    aliases: BTreeMap<String, String>,
    faults: &[String],
) -> Result<Built> {
    // what is on the board, with the parts of its modules, before anything is changed
    let mut whole = Wiring::new(netlist.clone(), BTreeMap::new());
    inside::expand(library, &mut whole)?;
    let whole = whole.components;
    let known = identify::Known::of(library, &whole);
    for reference in harness.overrides.keys().chain(harness.plugs.keys()) {
        let on_board = whole.iter().any(|component| component.reference == *reference);
        if on_board && harness.plugs.contains_key(reference) {
            bail!("plug {reference} has the same name as a part on the board");
        }
        if !on_board && harness.overrides.contains_key(reference) {
            bail!("[parts.{reference}]: there is no such part on the board");
        }
    }
    for program in harness.programs.values() {
        for part in [Some(&program.processor), program.into.as_ref(), program.over.as_ref()].into_iter().flatten() {
            if !whole.iter().any(|component| component.reference == *part) && !harness.plugs.contains_key(part) {
                bail!("[program.{}]: there is no part {part} on the board", program.processor);
            }
        }
    }
    let mut plugs = harness.plugs.clone();
    let mut pulled_out = Vec::new();
    for fit in fits::fits(&known, &plugs) {
        // a board file says what is plugged in; without one it is what the board needs to run
        if harness.is_written || !fit.supplies {
            pulled_out.push(fit.name.clone());
        }
        plugs.insert(fit.name, fit.plug);
    }
    for (name, plug) in &mut plugs {
        plugin::resolve(library, plug).with_context(|| format!("plug {name}"))?;
    }
    let sits_at = plugs.iter().map(|(name, plug)| (name.clone(), fits::sits_at(plug, &whole))).collect();
    let mut wiring = Wiring::new(netlist, plugs);
    wiring.aliases = aliases;
    // A module comes with its parts once its pads are as they will be; then it is the turn of what is about these parts.
    let modules: Vec<String> =
        whole.iter().filter_map(|part| Some(format!("{}{}", inside::split(&part.reference)?.0, inside::MARK))).collect();
    let is_inner = |text: &str| modules.iter().any(|module| text.contains(module.as_str()));
    let mut placed = Vec::new();
    for inner in [false, true] {
        if inner {
            placed = inside::expand(library, &mut wiring)?;
        }
        for (reference, change) in harness.overrides.iter().filter(|(reference, _)| is_inner(reference) == inner) {
            let part = wiring.components.iter_mut().find(|component| component.reference == *reference);
            if let Some(component) = part {
                if let Some(fitted) = change.fitted {
                    component.fitted = fitted;
                    // what the drawing says about it in other ways counts no more
                    component.fields.retain(|name, _| !fitted || !identify::is_dnp(name));
                }
                if let Some(value) = &change.value {
                    component.value.clone_from(value);
                }
            }
        }
        if !inner {
            wiring.join_bridged(library);
        }
        for text in faults.iter().filter(|text| is_inner(text) == inner) {
            let fault = faults::Fault::parse(text)?;
            wiring.apply(&fault).with_context(|| format!("fault '{text}'"))?;
        }
    }
    let plugs = wiring.connect_plugs()?;

    placed.retain(|part| wiring.components.iter().any(|own| own.reference == part.reference));
    let mut built = Built { merged_nets: wiring.merged_nets(), sits_at, inner: placed, ..Built::default() };
    let mut kinds = BTreeMap::new();
    let mut left_open = BTreeSet::new();
    let mut uncompiled: Vec<String> = Vec::new();
    let is_uncompiled = |model: &String| loader::unbuilt().iter().any(|source| source.models.contains(model));
    for component in &wiring.components {
        let mut identified = known.identify(component).into_owned();
        let revalued = wiring.revalued.contains(&component.reference);
        if revalued && identified.coverage.status == Status::Unmodelled {
            bail!("value {} {}: {}", component.reference, component.value, identified.coverage.why);
        }
        if let Some(change) = harness.overrides.get(&component.reference) {
            override_part(&mut identified, change, revalued).with_context(|| format!("[parts.{}]", component.reference))?;
        }
        identified.findings.extend(identified.part.as_ref().and_then(shape::always_joined));
        for pin in &component.pins {
            kinds.insert((component.reference.clone(), pin.number.clone()), pin.kind.clone());
        }
        if identified.coverage.status == Status::NotFitted {
            left_open.extend(component.pins.iter().filter_map(|pin| pin.net.clone()));
        }
        if identified.useless.as_ref().is_some_and(is_uncompiled) {
            uncompiled.push(component.reference.clone());
        } else {
            built.checks.extend(identified.findings);
        }
        built.coverage.push(identified.coverage);
        built.spec.parts.extend(identified.part);
    }
    let mut plugs = plugs;
    for plug in &mut plugs {
        let Err(why) = models::need(&plug.model) else { continue };
        if is_uncompiled(&plug.model) {
            uncompiled.push(plug.reference.clone());
        } else {
            let name = &plug.reference;
            let story = format!("{name} does nothing here: {why}");
            built.checks.push(finding(Severity::Error, board::Kind::Library, &[name], &[], story));
        }
        "Unmodelled".clone_into(&mut plug.model);
    }
    if !uncompiled.is_empty() {
        let names: Vec<&str> = uncompiled.iter().map(String::as_str).collect();
        let story = format!(
            "{} parts do nothing here, because their models have not been compiled for this version of BoardSim: \
             `boardsim parts build` does that",
            uncompiled.len()
        );
        built.checks.push(finding(Severity::Error, board::Kind::Library, &names, &[], story));
    }
    let pulled = |part: PartSpec| PartSpec { pulled_out: pulled_out.contains(&part.reference), ..part };
    built.spec.parts.extend(plugs.into_iter().map(|plug| with_figures(library, pulled(plug))));
    built.spec.nets = wiring.nets;
    built.spec.faults = faults.to_vec();
    let runs = |model: &str| models::find(model).is_some_and(|model| model.processor);
    built.spec.processors = built.spec.parts.iter().filter(|part| runs(&part.model)).map(|part| part.reference.clone()).collect();
    built.programs = programs(harness, &built.spec, &mut built.checks)?;
    built.checks.extend(checks::run(&built.spec, &kinds, &left_open));
    built.checks.sort_by_key(|finding| std::cmp::Reverse(finding.severity));
    Ok(built)
}

/// Takes out programs whose file is not there: the board is worth a look without them.
fn drop_missing_programs(built: &mut Built, builds: &BTreeMap<String, String>) {
    let (there, missing) =
        std::mem::take(&mut built.programs).into_iter().partition(|program: &Program| host::fs::is_file(&program.file));
    built.programs = there;
    for program in missing {
        let (name, file) = (&program.processor, program.file.display());
        let build = builds.get(name).map_or_else(String::new, |build| format!(". Make it with: {build}"));
        let message = format!("{name} runs without its program: there is no {file}{build}");
        built.checks.push(finding(Severity::Error, board::Kind::Program, &[name], &[], message));
    }
}

/// A plug-in module is named by its model alone. If that is one with an entry, it gets the figures of the entry.
fn with_figures(library: &Library, mut plug: PartSpec) -> PartSpec {
    let entry = library.of_model(&plug.model);
    if loader::find(&plug.model).is_ok_and(|found| found.is_some()) {
        for (name, value) in entry.map(library::Entry::defaults).into_iter().flatten() {
            plug.params.entry(name).or_insert(value);
        }
    }
    plug
}

/// Who runs what. A program without its processor is no reason to give up: a fault may have removed the chip.
fn programs(harness: &Harness, spec: &BoardSpec, checks: &mut Vec<Finding>) -> Result<Vec<Program>> {
    let processors = &spec.processors;
    if processors.is_empty() {
        let message = "no chip that runs a program was found that BoardSim has a CPU for; only the other parts are simulated";
        checks.push(finding(Severity::Warning, board::Kind::Program, &[], &[], message.to_owned()));
    }
    let mut programs: Vec<Program> = harness.programs.values().cloned().collect();
    // a program for a module is meant for the chip in it
    for program in &mut programs {
        if let Ok(only) = inside::meant(&program.processor, processors.iter().map(String::as_str)) {
            program.processor = only.to_owned();
        }
    }
    if let Some(file) = &harness.firmware {
        match &processors[..] {
            [] => {}
            [only] if programs.iter().any(|program| program.processor == *only) => {}
            [only] => programs.push(Program { processor: only.clone(), file: file.clone(), ..Program::default() }),
            several => bail!(
                "'firmware' is for a board with one processor, and this one has {}: write [program.{}] and so on",
                several.join(", "),
                several[0]
            ),
        }
    }
    programs.retain(|program| {
        let known = processors.contains(&program.processor);
        if !known {
            let name = &program.processor;
            let why = match spec.parts.iter().find(|part| part.reference == *name) {
                Some(part) => format!("BoardSim cannot run programs on {name} ({})", part.value),
                None => format!("{name} is not on the board"),
            };
            let message = format!("{} does not run: {why}", program.file.display());
            checks.push(finding(Severity::Error, board::Kind::Program, &[name], &[], message));
            return false;
        }
        true
    });
    Ok(programs)
}

/// What the harness says beats the library, except for a value that a fault has just replaced.
fn override_part(identified: &mut Identified, change: &Override, revalued: bool) -> Result<()> {
    let Some(part) = &mut identified.part else { return Ok(()) };
    if let Some(model) = &change.model {
        if models::find(model).is_none_or(|model| model.external) {
            bail!("'{model}' is not a model for a part on the board");
        }
        part.model.clone_from(model);
        identified.coverage.model.clone_from(model);
        identified.coverage.status = if model == "Unmodelled" { Status::Unmodelled } else { Status::Modelled };
        "model set in board.toml".clone_into(&mut identified.coverage.why);
    }
    for (number, role) in &change.pins {
        match part.pins.iter_mut().find(|pin| pin.number == *number) {
            Some(pin) => pin.name.clone_from(role),
            None => bail!("there is no pad {number}"),
        }
    }
    for (key, value) in &change.params {
        if !(revalued && identified.from_value.contains(key)) {
            part.params.insert(key.clone(), value.clone());
        }
        if let Some((_, remark)) = identified.unread.take_if(|(missed, _)| missed == key) {
            // it is known now, so there is nothing more to say about it
            let rest: Vec<&str> = identified.coverage.why.split("; ").filter(|part| *part != remark).collect();
            identified.coverage.status = if rest.is_empty() { Status::Modelled } else { identified.coverage.status };
            identified.coverage.why = rest.join("; ");
        }
    }
    Ok(())
}

fn finding(severity: Severity, kind: board::Kind, parts: &[&str], nets: &[&str], message: String) -> Finding {
    Finding::new(severity, kind, parts, nets, message)
}

#[cfg(test)]
mod tests;
