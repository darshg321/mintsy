//! The projects that are known on this computer, and how one is made, found, moved and thrown away. Where a project is the user
//! decides: there is no place that is taken by itself. Only a list of their folders is kept.
use crate::disk::{self, Result};
use crate::{BOARD, IGNORED, LOCK, Project, now};
use host::time::{Duration, Instant};
use kicad::Harness;
use std::path::{Path, PathBuf};

/// Projects that are known by one name can hardly be told apart in this list, so nobody needs more.
const MOST_OF_A_NAME: u32 = 10_000;
/// Who has the lock of a project that is not finished yet.
const MAKER: &str = "a program that is making it";
/// For somebody else who is making the same project.
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Debug, Clone)]
pub struct Known {
    /// One folder per line.
    list: PathBuf,
    trash: PathBuf,
}

/// What would be made, or is there already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub folder: PathBuf,
    pub is_new: bool,
}

impl Known {
    /// `~/.config/boardsim/projects.txt`, and the trash of the desktop.
    pub fn usual() -> Result<Self> {
        let home = host::home_dir();
        let folder = |variable: &str, usual: &str| {
            let set = std::env::var_os(variable).map(PathBuf::from).filter(|path| path.is_absolute());
            set.or_else(|| Some(home.as_ref()?.join(usual))).ok_or("this user has no home folder")
        };
        let list = folder("XDG_CONFIG_HOME", ".config")?.join("boardsim/projects.txt");
        Ok(Self { list, trash: folder("XDG_DATA_HOME", ".local/share")?.join("Trash") })
    }
    /// A list and a trash somewhere else, for tests.
    pub fn at(folder: &Path) -> Self {
        Self { list: folder.join("projects.txt"), trash: folder.join("trash") }
    }

    /// Their folders, also those that are gone.
    pub fn folders(&self) -> Vec<PathBuf> {
        disk::read_text(&self.list).unwrap_or_default().lines().filter(|line| !line.is_empty()).map(PathBuf::from).collect()
    }
    pub fn all(&self) -> Vec<Project> {
        self.folders().iter().filter_map(|folder| Project::at(folder)).collect()
    }
    /// Puts a folder on the list or takes it off.
    fn note(&self, folder: &Path, is_there: bool) -> Result {
        // reading and writing is one step for other programs
        let _lock = disk::Lock::wait(&self.list.with_extension("lock"))?;
        let before = self.folders();
        let mut all: Vec<PathBuf> = before.iter().filter(|own| *own != folder).cloned().collect();
        if is_there {
            // one that is gone and had the same name is most likely this one, at its old place
            all.retain(|own| host::fs::is_dir(own) || own.file_name() != folder.file_name());
            all.push(folder.to_owned());
        }
        if all.len() == before.len() && before.iter().any(|own| own == folder) == is_there {
            return Ok(());
        }
        let text = all.iter().fold(String::new(), |text, path| text + &path.to_string_lossy() + "\n");
        disk::write(&self.list, text.as_bytes())
    }

    pub fn named(&self, name: &str) -> Option<Project> {
        self.all().into_iter().find(|project| project.name().eq_ignore_ascii_case(name))
    }
    pub fn must(&self, name: &str) -> Result<Project> {
        if let Some(project) = self.named(name) {
            return Ok(project);
        }
        let gone = self.folders().into_iter().find(|folder| folder.file_name().is_some_and(|own| own.eq_ignore_ascii_case(name)));
        if let Some(gone) = gone {
            return Err(format!("{} is gone. If it was moved, `load` it from its new place once", gone.display()));
        }
        let names: Vec<String> = self.all().iter().map(Project::name).collect();
        Err(if names.is_empty() {
            format!("there is no project {name}, and no other one is known")
        } else {
            format!("there is no project {name}; there are {}", names.join(", "))
        })
    }
    /// Takes a project off the list. Nothing happens to its folder.
    pub fn forget(&self, name: &str) -> Result<PathBuf> {
        let folder =
            self.folders().into_iter().find(|folder| folder.file_name().is_some_and(|own| own.eq_ignore_ascii_case(name)));
        let folder = folder.ok_or_else(|| format!("there is no project {name} in the list"))?;
        self.note(&folder, false)?;
        Ok(folder)
    }

    /// The project that is meant: by its name, its folder, or the board it was made from.
    pub fn find(&self, wanted: &str) -> Result<Option<Project>> {
        let is_name = !wanted.contains('/') && wanted != "." && wanted != "..";
        if let Some(project) = self.named(wanted).filter(|_| is_name) {
            return Ok(Some(project));
        }
        let path = kicad::expand_home(wanted);
        if let Some(project) = in_folder(&path) {
            self.note(project.folder(), true)?;
            return Ok(Some(project));
        }
        // a name that nothing has: not only a path that does not exist
        if is_name && !host::fs::exists(&path) {
            return self.must(wanted).map(Some);
        }
        let board = kicad::board_file(&path).map_err(|error| format!("{error:#}"))?;
        // a board may have several projects: the one that somebody has open is meant
        let mut own: Vec<Project> = self.all().into_iter().filter(|project| is_from(project, &board)).collect();
        let open = own.iter().position(|project| project.running().is_some()).unwrap_or(0);
        Ok((open < own.len()).then(|| own.swap_remove(open)))
    }

    /// Where the project of a board would be if the user chose this folder. Writes nothing. An empty or a new folder becomes the
    /// project itself, in one with other things it gets a folder of its own, called after the board.
    pub fn plan(&self, board: &Path, chosen: &Path, name: Option<&str>) -> Result<Place> {
        let board = kicad::board_file(board).map_err(|error| format!("{error:#}"))?;
        let chosen = host::fs::absolute(chosen).map_err(disk::at(chosen))?;
        if host::fs::exists(&chosen) && !host::fs::is_dir(&chosen) {
            return Err(format!("{} is a file; a project is a folder", chosen.display()));
        }
        if let Some(project) = Project::at(&chosen) {
            if is_from(&project, &board) {
                return Ok(Place { folder: chosen, is_new: false });
            }
            return Err(format!("{} is the project of another board", chosen.display()));
        }
        if is_empty(&chosen) {
            return Ok(Place { folder: chosen, is_new: true });
        }
        let harness = Harness::load(&board).map_err(|error| format!("{error:#}"))?;
        let name = plain(name.unwrap_or(&harness.name));
        for number in 1..MOST_OF_A_NAME {
            let folder = chosen.join(if number == 1 { name.clone() } else { format!("{name}-{number}") });
            if Project::at(&folder).is_some_and(|project| is_from(&project, &board)) {
                return Ok(Place { folder, is_new: false });
            }
            if !host::fs::exists(&folder) || host::fs::is_dir(&folder) && is_empty(&folder) {
                return Ok(Place { folder, is_new: true });
            }
        }
        Err(format!("{} is full of boards called {name}", chosen.display()))
    }

    /// Makes the project of a board, or finds it there. The board itself is only read.
    pub fn make(&self, board: &Path, chosen: &Path, name: Option<&str>) -> Result<Project> {
        let Place { folder, is_new } = self.plan(board, chosen, name)?;
        let project = Project { folder };
        if is_new {
            let was_there = host::fs::exists(&project.folder);
            host::fs::create_dir_all(&project.folder).map_err(disk::at(&project.folder))?;
            let start = Instant::now();
            let lock = loop {
                match project.lock(MAKER) {
                    Ok(lock) => break Some(lock),
                    // somebody else has made it, and runs it already
                    Err(_) if Project::at(&project.folder).is_some() => break None,
                    Err(who) if start.elapsed() > PATIENCE => {
                        return Err(format!("{} is in use by {who}", project.folder.display()));
                    }
                    Err(_) => host::thread::sleep(Duration::from_millis(20)),
                }
            };
            // somebody else may have made it a moment ago
            let made = if Project::at(&project.folder).is_none() { project.fill(board) } else { Ok(()) };
            if made.is_err() {
                // nothing was in it before
                let _ = host::fs::remove_dir_all(&project.folder);
                let _ = was_there.then(|| host::fs::create_dir(&project.folder));
            }
            drop(lock);
            made?;
        }
        self.note(&project.folder, true)?;
        Ok(project)
    }

    fn at_rest(&self, name: &str) -> Result<Project> {
        let project = self.must(name)?;
        match project.running() {
            Some(session) => Err(format!("{name} is running as {session}: `stop` it first")),
            None => Ok(project),
        }
    }
    pub fn rename(&self, name: &str, to: &str) -> Result<Project> {
        let project = self.at_rest(name)?;
        self.moved(&project, &project.folder.with_file_name(plain(to)))
    }
    /// Into a folder that is there, or to a new place.
    pub fn move_to(&self, name: &str, place: &Path) -> Result<Project> {
        let project = self.at_rest(name)?;
        self.moved(&project, &new_place(&project, place)?)
    }
    fn moved(&self, project: &Project, place: &Path) -> Result<Project> {
        disk::move_folder(&project.folder, place)?;
        let new = Project { folder: place.to_owned() };
        self.note(&project.folder, false)?;
        self.note(&new.folder, true)?;
        new.call()?;
        Ok(new)
    }
    pub fn copy(&self, name: &str, place: &Path) -> Result<Project> {
        let project = self.at_rest(name)?;
        let place = new_place(&project, place)?;
        if host::fs::exists(&place) {
            return Err(format!("{} is there already", place.display()));
        }
        if place.starts_with(&project.folder) {
            return Err("a project cannot be copied into itself".into());
        }
        let new = Project { folder: place };
        disk::copy_folder(&project.folder, &new.folder)?;
        self.note(&new.folder, true)?;
        new.call()?;
        Ok(new)
    }
    /// Into the trash of the desktop. Returns where it lies there.
    pub fn delete(&self, name: &str) -> Result<PathBuf> {
        let project = self.at_rest(name)?;
        let trashed = disk::trash(&project.folder, &self.trash)?;
        self.note(&project.folder, false)?;
        Ok(trashed)
    }
}

/// The project whose folder or board file this is.
fn in_folder(path: &Path) -> Option<Project> {
    let folder = if path.file_name().is_some_and(|name| name == BOARD) { path.parent().unwrap_or(Path::new(".")) } else { path };
    Project::at(folder)
}
fn is_from(project: &Project, board: &Path) -> bool {
    let from = project.harness().ok().and_then(|harness| harness.from);
    from.is_some_and(|from| from == board || host::fs::canonicalize(&from).is_ok_and(|from| from == board))
}
/// Nothing is in it, or somebody is making a project there at this moment.
fn is_empty(folder: &Path) -> bool {
    let is_lock = |entry: &PathBuf| entry.file_name().is_some_and(|name| name == LOCK);
    disk::list(folder).iter().all(is_lock) || disk::Lock::holder(&folder.join(LOCK)).is_some_and(|who| who == MAKER)
}
fn new_place(project: &Project, place: &Path) -> Result<PathBuf> {
    let place = host::fs::absolute(place).map_err(disk::at(place))?;
    let is_used = host::fs::is_dir(&place) && !disk::list(&place).is_empty();
    // an empty folder is what somebody made for it in a file dialog
    if host::fs::is_dir(&place) && !is_used {
        host::fs::remove_dir(&place).map_err(disk::at(&place))?;
    }
    Ok(if is_used { place.join(project.name()) } else { place })
}

impl Project {
    /// Everything that a new project begins with.
    fn fill(&self, board: &Path) -> Result {
        let from = kicad::board_file(board).map_err(|error| format!("{error:#}"))?;
        let mut harness = Harness::load(&from).map_err(|error| format!("{error:#}"))?;
        harness.name = self.name();
        (harness.from, harness.made) = (Some(from), now());
        harness.schematic = absolute(&harness.schematic);
        harness.pcb = absolute(&harness.pcb);
        for program in harness.programs.values_mut() {
            program.file = absolute(&program.file);
        }
        harness.firmware = harness.firmware.as_deref().map(absolute);
        self.keep_source(&harness)?;
        disk::write(&self.folder.join(".gitignore"), IGNORED.as_bytes())?;
        let state = harness.state.to_text().map_err(|error| format!("{error:#}"))?;
        disk::write(&self.state_file(), state.as_bytes())?;
        // last, because it makes the folder a project
        self.write_harness(&harness)
    }
    /// Its board has the name of its folder.
    fn call(&self) -> Result {
        let mut harness = self.harness()?;
        harness.name = self.name();
        self.write_harness(&harness)
    }
}

fn absolute(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() { PathBuf::new() } else { host::fs::absolute(path).unwrap_or_else(|_| path.to_owned()) }
}

/// A name that is a folder's name everywhere, and a session's.
pub fn plain(name: &str) -> String {
    let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let name = name.trim_matches('-');
    if name.is_empty() { "board".into() } else { name.chars().take(60).collect() }
}
