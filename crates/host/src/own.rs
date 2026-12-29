//! The folders that a user has for settings, caches and the like ("XDG Base Directory Specification"). Everything that a program keeps for itself goes below
//! one of them, and this is the only place that knows where they are.
//!
//! Tests may not touch those of whoever runs them, neither by themselves nor through a program that they start. A test program gets others here, whether it
//! asks for that or not. A program that a test starts has to be given some with `BOARDSIM_APART`, and stops when it has not. That goes by names and
//! places of files, so a program that is packed for others leaves it out (`build.rs`).
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Names a folder to use instead of the home folder for all that is kept: `$BOARDSIM_APART/.config/boardsim` and so on.
pub const APART: &str = "BOARDSIM_APART";

/// Settings and what somebody has made for all boards.
pub fn config_dir() -> Option<PathBuf> {
    own("XDG_CONFIG_HOME", ".config").map(|folder| folder.join("boardsim"))
}
/// What can be made again: nothing is lost with it.
pub fn cache_dir() -> Option<PathBuf> {
    own("XDG_CACHE_HOME", CACHE).map(|folder| folder.join("boardsim"))
}
/// How the window was left, and notes for whoever looks for a mistake.
pub fn state_dir() -> Option<PathBuf> {
    own("XDG_STATE_HOME", ".local/state").map(|folder| folder.join("boardsim"))
}
/// The trash of the desktop, which is shared by all programs.
pub fn trash_dir() -> Option<PathBuf> {
    own("XDG_DATA_HOME", ".local/share").map(|folder| folder.join("Trash"))
}

const CACHE: &str = ".cache";

fn own(variable: &str, usual: &str) -> Option<PathBuf> {
    if let Some(apart) = apart() {
        // what takes long to make is kept with what cargo has built, and there again the next time
        let kept = apart.kept.as_ref().filter(|_| usual == CACHE);
        return Some(kept.map_or_else(|| apart.folder.join(usual), |kept| kept.join(usual)));
    }
    let named = std::env::var_os(variable).map(PathBuf::from).filter(|folder| folder.is_absolute());
    named.or_else(|| Some(crate::home_dir()?.join(usual)))
}

struct Apart {
    folder: PathBuf,
    kept: Option<PathBuf>,
}

/// A test, or a program that one has started: it leaves this computer alone, also its USB, unless it is told otherwise.
pub fn is_apart() -> bool {
    apart().is_some()
}

/// `None` for a program that somebody uses.
fn apart() -> Option<&'static Apart> {
    static OWN: OnceLock<Option<Apart>> = OnceLock::new();
    let find = || {
        if let Some(folder) = std::env::var_os(APART).map(PathBuf::from).filter(|folder| folder.is_absolute()) {
            return Some(Apart { folder, kept: None });
        }
        if option_env!("BOARDSIM_PACKED").is_some() || crate::IN_BROWSER {
            return None;
        }
        if let Some(kept) = std::env::current_exe().ok().as_deref().and_then(tests_of) {
            crate::sweep_temp();
            let folder = crate::temp_dir().join(format!("boardsim-test-{}", crate::process_id()));
            return Some(Apart { folder, kept: Some(kept) });
        }
        let starter = started_by()?;
        assert!(
            tests_of(&starter).is_none(),
            "{} is a test and has started this program, which would use settings, caches and parts of whoever runs the tests: give it a folder of its \
             own in {APART}",
            starter.display()
        );
        None
    };
    OWN.get_or_init(find).as_ref()
}

/// The program that has started this one.
fn started_by() -> Option<PathBuf> {
    let about = std::fs::read_to_string("/proc/self/stat").ok()?;
    // "4711 (name, which may have brackets) S 4710 ..."
    let parent: u32 = about.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()?;
    std::fs::read_link(format!("/proc/{parent}/exe")).ok()
}

/// Whether cargo has built this file as a test or an example, and where it may keep something: in the folder of the profile, `target/debug`.
/// Tests are called "parts-0123456789abcdef"; a program has its name without that number.
fn tests_of(program: &Path) -> Option<PathBuf> {
    let is_number = |text: &str| text.len() == 16 && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    let is_test = program.file_name()?.to_str()?.rsplit_once('-').is_some_and(|(_, number)| is_number(number));
    let is_example = program.parent()?.ends_with("examples");
    let built = program.ancestors().find(|folder| ["build", "deps", "examples"].iter().any(|name| folder.ends_with(name)))?;
    (is_test || is_example).then(|| built.parent().map(|profile| profile.join("tests")))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_program_is_known_by_its_name_and_place() {
        let kept = |path: &str| tests_of(Path::new(path)).map(|folder| folder.display().to_string());
        for path in [
            "/x/target/debug/deps/parts-0123456789abcdef",
            "/x/target/debug/build/gui/86f498b2fcbade46/out/parts-86f498b2fcbade46",
            "/x/target/debug/examples/picture",
        ] {
            assert_eq!(kept(path).as_deref(), Some("/x/target/debug/tests"), "{path}");
        }
        for path in
            ["/x/target/debug/boardsim", "/usr/lib/boardsim/boardsim", "/home/x/build/boardsim", "/usr/bin/tool-0123456789abcdef"]
        {
            assert_eq!(kept(path), None, "{path}");
        }
    }

    #[test]
    fn no_test_gets_the_folders_of_who_runs_it() {
        for folder in [config_dir(), cache_dir(), state_dir(), trash_dir()] {
            let folder = folder.unwrap();
            assert!(folder.components().any(|part| part.as_os_str().to_string_lossy().contains("test")), "{}", folder.display());
        }
        assert!(started_by().is_some());
    }
}
