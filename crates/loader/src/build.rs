//! Compiles the crates of models, all that are wanted in one go, because most of the time goes into what they share. The
//! library's own come ready built with the program; this is for people and agents who write one, and for whoever packs a program.
use crate::sources::{Source, Sums, program_folder};
use crate::workshop::{self, Workshop};
use serde_json::Value;
use std::fmt;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};

/// Modules of other versions of this program that are kept: whoever works on it goes back and forth.
const VERSIONS_KEPT: usize = 4;

/// Why there is no module. `output` is what the compiler had to say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildError {
    pub message: String,
    pub output: String,
    pub mistakes: Vec<Mistake>,
}
/// An error of the compiler and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mistake {
    pub file: PathBuf,
    pub line: usize,
    pub message: String,
}
impl BuildError {
    /// The last lines of what the compiler had to say, where a failure is.
    pub fn end(&self) -> String {
        const LINES: usize = 30;
        let lines: Vec<&str> = self.output.lines().collect();
        lines[lines.len().saturating_sub(LINES)..].join("\n")
    }
}
impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// How far a build has come.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    /// Models that are finished, of `total`.
    pub done: usize,
    pub total: usize,
    /// The crate that has just been finished.
    pub now: String,
}
pub type Watch<'a> = &'a mut dyn FnMut(&Progress);

static PROGRESS: Mutex<Option<Progress>> = Mutex::new(None);

/// How far compiling is, for whoever waits for it on another thread. `None`: nothing is being compiled.
pub fn progress() -> Option<Progress> {
    PROGRESS.lock().unwrap_or_else(PoisonError::into_inner).clone()
}
fn tell(progress: Option<Progress>) {
    *PROGRESS.lock().unwrap_or_else(PoisonError::into_inner) = progress;
}

/// What became of one crate.
#[derive(Debug)]
pub struct Built {
    pub name: String,
    /// The file, which `find` loads from then on.
    pub result: Result<PathBuf, BuildError>,
    /// False if it had been built already.
    pub new: bool,
}

/// Compiles every one of these crates whose module is missing or older than its sources.
pub fn build(sources: &[Source], watch: Watch) -> Vec<Built> {
    let mut built: Vec<Built> = Vec::new();
    // the name of the file is that of the sources as they are now: they may change while the compiler works
    let mut waiting: Vec<Job> = Vec::new();
    let mut sums = Sums::default();
    for source in sources {
        match source.file_by(&mut sums) {
            file if file.is_file() => built.push(Built { name: source.name.clone(), result: Ok(file), new: false }),
            file => waiting.push(Job { source, file }),
        }
    }
    if waiting.is_empty() {
        return built;
    }
    let toolchain = match Toolchain::find() {
        Ok(toolchain) => toolchain,
        Err(error) => {
            let failed = |job: &Job| Built { name: job.source.name.clone(), result: Err(error.clone()), new: false };
            built.extend(waiting.iter().map(failed));
            return built;
        }
    };
    let mut progress = Progress { total: waiting.len(), ..Progress::default() };
    tell(Some(progress.clone()));
    // one call for all that lie in the same place and want no optimisation across crates, one call for each of the others
    let mut calls: Vec<Vec<Job>> = Vec::new();
    for job in waiting {
        let alike = |other: &Source| {
            other.lto.is_none() && job.source.lto.is_none() && other.folder.parent() == job.source.folder.parent()
        };
        match calls.iter_mut().find(|call| alike(call[0].source)) {
            Some(call) => call.push(job),
            None => calls.push(vec![job]),
        }
    }
    for call in calls {
        let results = toolchain.compile(&call, &mut |name, finished| {
            progress.done += usize::from(finished);
            name.clone_into(&mut progress.now);
            tell(Some(progress.clone()));
            watch(&progress);
        });
        built.extend(call.iter().zip(results).map(|(job, result)| Built { name: job.source.name.clone(), result, new: true }));
    }
    let mut sums = Sums::default();
    tell(None);
    sources.iter().for_each(|source| tidy(source, &source.file_by(&mut sums)));
    built
}

/// Modules of this program that no longer belong to the sources of their crate, and those of versions long gone.
pub(crate) fn tidy(source: &Source, file: &Path) {
    let (Some(folder), Some(store)) = (file.parent().filter(|_| file.is_file()), file.ancestors().nth(2)) else { return };
    let items = |folder: &Path| std::fs::read_dir(folder).into_iter().flatten().flatten().map(|item| item.path());
    let name = |path: &Path| path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    // "bmp280-0123456789abcdef.so"
    let is_own = |path: &PathBuf| name(path).rsplit_once('-').is_some_and(|(own, _)| own == source.name);
    for old in items(folder).filter(|path| path != file && is_own(path)) {
        let _ = std::fs::remove_file(old);
    }
    let is_version = |path: &PathBuf| path.is_dir() && name(path).len() == board::FINGERPRINT.len();
    let mut versions: Vec<PathBuf> = items(store).filter(is_version).filter(|path| path != folder).collect();
    versions.sort_by_key(|path| std::cmp::Reverse(std::fs::metadata(path).and_then(|meta| meta.modified()).ok()));
    for old in versions.into_iter().skip(VERSIONS_KEPT) {
        let _ = std::fs::remove_dir_all(old);
    }
}

struct Job<'a> {
    source: &'a Source,
    /// Where the module goes.
    file: PathBuf,
}

struct Toolchain {
    cargo: PathBuf,
    /// Name of the toolchain for `rustup`, if another one than usual is needed.
    release: Option<String>,
    /// The sources of `BoardSim`.
    program: PathBuf,
}

fn error(message: impl Into<String>) -> BuildError {
    BuildError { message: message.into(), ..BuildError::default() }
}

/// The program `name` as it would be started from a shell, or from where Rust is usually installed.
fn tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let standard = std::env::home_dir().map(|home| home.join(".cargo/bin"));
    let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&path).chain(standard).map(|folder| folder.join(&name)).find(|file| file.is_file())
}

/// Whether this computer can compile models at all, in one sentence if it cannot.
pub fn can_build() -> Result<(), String> {
    Toolchain::find().map(|_| ()).map_err(|error| error.message)
}

impl Toolchain {
    fn find() -> Result<Self, BuildError> {
        if host::IN_BROWSER {
            return Err(error("a browser cannot compile models: that takes the installed BoardSim"));
        }
        let Some(cargo) = tool("cargo") else {
            return Err(error(
                "this computer has no Rust compiler to do that: install one from https://rustup.rs. Parts without code of their own \
                 need none",
            ));
        };
        let program =
            program_folder().ok_or_else(|| error("the sources of BoardSim that this takes are not beside the library"))?;
        // "rustc 1.101.0 (4fe83d837 2026-12-22)"
        let there = tool("rustc").and_then(|rustc| Command::new(rustc).arg("--version").current_dir(&program).output().ok());
        let there = there.map_or_default(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned());
        let release = |text: &str| text.split(' ').nth(1).map(str::to_owned);
        let wanted = release(env!("BUILT_WITH")).filter(|_| there != env!("BUILT_WITH"));
        if let Some(wanted) = &wanted
            && tool("rustup").is_none()
        {
            let there = release(&there).unwrap_or_else(|| "none".to_owned());
            return Err(error(format!(
                "that takes Rust {wanted}, with which this BoardSim is made, and this computer has {there}: install {wanted} with \
                 rustup, https://rustup.rs"
            )));
        }
        Ok(Self { cargo, release: wanted, program })
    }

    fn cargo(&self, place: &Path) -> Command {
        let mut command = Command::new(&self.cargo);
        command.current_dir(place);
        // what cargo tells programs that it runs itself is not meant for this one
        let told = ["CARGO_MANIFEST_", "CARGO_PKG_", "CARGO_BIN_", "CARGO_CRATE_", "CARGO_PRIMARY_", "CARGO_TARGET_TMPDIR"];
        for (key, _) in std::env::vars_os().filter(|(key, _)| told.iter().any(|told| key.to_string_lossy().starts_with(told))) {
            command.env_remove(key);
        }
        if let Some(release) = &self.release {
            command.env("RUSTUP_TOOLCHAIN", release);
        }
        command
    }

    /// `seen` hears of every crate that is finished, and whether it is one of those wanted.
    fn compile(&self, jobs: &[Job], seen: &mut dyn FnMut(&str, bool)) -> Vec<Result<PathBuf, BuildError>> {
        let fail = |message: String| jobs.iter().map(|_| Err(error(message.clone()))).collect::<Vec<_>>();
        let first = jobs[0].source;
        let sources: Vec<&Source> = jobs.iter().map(|job| job.source).collect();
        let Workshop { place, target, alone: _alone } = match workshop::prepare(&sources, &self.program) {
            Ok(workshop) => workshop,
            Err(why) => return fail(format!("cannot prepare the build: {why}")),
        };
        let mut command = self.cargo(&place);
        command.arg(if first.lto.is_some() { "rustc" } else { "build" });
        command.args(["--profile", "module", "--lib", "--message-format=json", "--target-dir"]).arg(target);
        // link-time optimisation takes most of the time and gives a small model nothing, so only crates that ask for it get it
        command.arg("--config").arg(format!("profile.module.lto=\"{}\"", first.lto.as_deref().unwrap_or("off")));
        if first.lto.is_some() {
            // cargo leaves it out without a word if it has to make a Rust library too
            command.args(["--crate-type", "cdylib"]);
        } else {
            command.arg("--keep-going");
        }
        if let Some(limit) = few_at_once() {
            command.arg("--jobs").arg(limit.to_string());
        }
        for source in sources {
            command.arg("--package").arg(&source.name);
        }
        let wanted: Vec<&str> = jobs.iter().map(|job| job.source.name.as_str()).collect();
        let heard = match Heard::from(command, &mut |name| seen(name, wanted.contains(&name))) {
            Ok(heard) => heard,
            Err(why) => return fail(format!("the Rust compiler does not start: {why}")),
        };
        if let Err(why) = workshop::same_versions(&place, &self.program) {
            return fail(why);
        }
        jobs.iter().map(|job| heard.result(job, &place)).collect()
    }
}

/// What cargo said.
#[derive(Default)]
struct Heard {
    /// Crate and library file.
    made: Vec<(String, PathBuf)>,
    /// Crate and error.
    mistakes: Vec<(String, Mistake)>,
    /// As the compiler writes it for people.
    output: String,
}

impl Heard {
    fn from(mut command: Command, seen: &mut dyn FnMut(&str)) -> std::io::Result<Self> {
        let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let errors = child.stderr.take().map(|mut errors| {
            std::thread::spawn(move || {
                let mut text = String::new();
                let _ = errors.read_to_string(&mut text);
                text
            })
        });
        let mut heard = Self::default();
        for line in child.stdout.take().map(BufReader::new).into_iter().flat_map(BufRead::lines) {
            let Ok(message) = serde_json::from_str::<Value>(&line?) else { continue };
            let name = message["target"]["name"].as_str().unwrap_or_default();
            match message["reason"].as_str() {
                Some("compiler-artifact") => {
                    let files = message["filenames"].as_array().into_iter().flatten().filter_map(Value::as_str);
                    let library = files
                        .map(PathBuf::from)
                        .find(|file| file.extension().is_some_and(|e| e == std::env::consts::DLL_EXTENSION));
                    heard.made.extend(library.map(|file| (name.to_owned(), file)));
                    seen(name);
                }
                Some("compiler-message") => heard.note(name, &message["message"]),
                _ => {}
            }
        }
        child.wait()?;
        if let Some(Ok(errors)) = errors.map(std::thread::JoinHandle::join) {
            heard.output.push_str(&errors);
        }
        Ok(heard)
    }

    fn note(&mut self, name: &str, message: &Value) {
        self.output.push_str(message["rendered"].as_str().unwrap_or_default());
        // "aborting due to 2 previous errors" has no place
        let place = message["spans"].as_array().into_iter().flatten().find(|span| span["is_primary"] == true);
        if let (Some(place), "error") = (place, message["level"].as_str().unwrap_or_default()) {
            let file = PathBuf::from(place["file_name"].as_str().unwrap_or_default());
            let line = place["line_start"].as_u64().unwrap_or(0) as usize;
            let message = message["message"].as_str().unwrap_or_default().to_owned();
            self.mistakes.push((name.to_owned(), Mistake { file, line, message }));
        }
    }

    fn result(&self, job: &Job, place: &Path) -> Result<PathBuf, BuildError> {
        let name = &job.source.name;
        // cargo calls the target `gps_ublox` whether the crate has a dash or not
        let is = |other: &str| other.replace('-', "_") == name.replace('-', "_");
        if let Some((_, made)) = self.made.iter().find(|(made, _)| is(made)) {
            let written = put(made, &job.file).map_err(|why| error(format!("cannot write {}: {why}", job.file.display())));
            return written.map(|()| job.file.clone());
        }
        let own: Vec<Mistake> = self.mistakes.iter().filter(|(crate_name, _)| is(crate_name)).map(|(_, m)| m.clone()).collect();
        let mistakes = if own.is_empty() { self.mistakes.iter().map(|(_, m)| m.clone()).collect() } else { own };
        let mistakes: Vec<Mistake> =
            mistakes.into_iter().map(|m| Mistake { file: workshop::original(&m.file, place, job.source), ..m }).collect();
        let first = mistakes.first().map(|m| format!("{}:{}: {}", m.file.display(), m.line, m.message));
        let first = first.or_else(|| self.output.lines().find(|line| line.starts_with("error")).map(str::to_owned));
        let first = first.unwrap_or_else(|| "the compiler gave no reason".to_owned());
        Err(BuildError { message: format!("the model {name} does not compile: {first}"), output: self.output.clone(), mistakes })
    }
}

/// How many compilers may run at once if there is little memory: each takes up to a gigabyte.
fn few_at_once() -> Option<u64> {
    let memory = std::fs::read_to_string("/proc/meminfo").ok()?;
    let free = memory.lines().find_map(|line| line.strip_prefix("MemAvailable:"))?;
    let gigabytes = free.split_whitespace().next()?.parse::<u64>().ok()? >> 20;
    (gigabytes < 4).then_some(gigabytes.max(1))
}

/// In one step, because another `BoardSim` may be loading it.
pub(crate) fn put(from: &Path, to: &Path) -> std::io::Result<()> {
    let folder = to.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let draft = folder.join(format!(".{}.new", std::process::id()));
    std::fs::copy(from, &draft)?;
    std::fs::rename(&draft, to)
}

/// What came of the tests of a crate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tested {
    pub passed: u32,
    pub failed: Vec<String>,
    pub output: String,
}

/// Runs the tests that lie with a model. `library`: the folder that the entries of the crate are in, which its tests read.
pub fn test(source: &Source, library: &Path) -> Result<Tested, BuildError> {
    let toolchain = Toolchain::find()?;
    let Workshop { place, target, alone: _alone } =
        workshop::prepare(&[source], &toolchain.program).map_err(|why| error(format!("cannot prepare the tests: {why}")))?;
    let mut command = toolchain.cargo(&place);
    // with the profile of modules, so that what both need is compiled once
    command.args(["test", "--profile", "module", "--no-fail-fast", "--package", &source.name, "--target-dir"]);
    command.arg(target);
    let folders = std::env::var_os("BOARDSIM_LIBRARY").unwrap_or_default();
    let folders = std::env::split_paths(&folders).filter(|folder| !folder.as_os_str().is_empty()).chain([library.to_owned()]);
    command.env("BOARDSIM_LIBRARY", std::env::join_paths(folders).unwrap_or_default());
    command.env("BOARDSIM_HOME", &toolchain.program);
    let output =
        command.stdin(Stdio::null()).output().map_err(|why| error(format!("the Rust compiler does not start: {why}")))?;
    let (said, wrong) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    let lines = || said.lines();
    let failed: Vec<String> =
        lines().filter_map(|line| Some(line.strip_prefix("test ")?.strip_suffix(" ... FAILED")?.to_owned())).collect();
    let passed = lines().filter(|line| line.starts_with("test ") && line.ends_with(" ... ok")).count() as u32;
    let output_of_all = format!("{said}{wrong}");
    if !output.status.success() && failed.is_empty() {
        let first = wrong.lines().find(|line| line.starts_with("error")).unwrap_or("the compiler gave no reason").to_owned();
        return Err(BuildError {
            message: format!("the tests of {} do not run: {first}", source.name),
            output: output_of_all,
            ..BuildError::default()
        });
    }
    Ok(Tested { passed, failed, output: output_of_all })
}
