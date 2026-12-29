//! Tests, and programs that they start, keep what they need in folders "boardsim-KIND-PID.." for temporary files. A test program ends without
//! tidying up behind its statics, and one that was stopped does not tidy up at all. So the next one does it.
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Once;
use std::time::Duration;

/// A folder that was changed later than this ago may belong to somebody whose numbers of processes are others, in a container.
const REST: Duration = Duration::from_secs(600);

/// Removes the folders of test programs that have ended. Once in a program, however often it is asked for.
pub fn sweep_temp() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| sweep(&crate::temp_dir(), REST));
}

fn sweep(folder: &Path, rest: Duration) {
    // without this list of processes all of them would look gone
    let Ok(me) = std::fs::metadata("/proc/self").map(|own| own.uid()) else { return };
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(process) = name.to_str().and_then(process_of) else { continue };
        let Ok(about) = std::fs::symlink_metadata(entry.path()) else { continue };
        let is_old = about.modified().ok().and_then(|when| when.elapsed().ok()).is_some_and(|age| age >= rest);
        if about.is_dir() && about.uid() == me && is_old && !Path::new("/proc").join(process).exists() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// "boardsim-gui-4711-2" -> "4711". The sessions of a user are in "boardsim-1000", which is no folder of a process.
fn process_of(name: &str) -> Option<&str> {
    let mut words = name.strip_prefix("boardsim-")?.split('-');
    words.next().filter(|kind| kind.starts_with(|c: char| c.is_ascii_lowercase()))?;
    words.find(|word| !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_digit()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_folders_of_processes_that_have_ended_go() {
        let gone = {
            let mut child = std::process::Command::new("true").spawn().unwrap();
            child.wait().unwrap();
            child.id()
        };
        let own = std::process::id();
        let folder = crate::temp_dir().join(format!("boardsim-sweep-{own}"));
        let name = |text: &str| text.replace("GONE", &gone.to_string()).replace("OWN", &own.to_string());
        let kept = ["boardsim-apart-OWN", "boardsim-GONE", "boardsim-GONE-demo", "other-apart-GONE", "boardsim-online-demo"];
        let removed =
            ["boardsim-apart-GONE", "boardsim-gui-GONE-2", "boardsim-far-library-GONE", "boardsim-test-GONE-ThreadId(12)"];
        for text in kept.iter().chain(&removed) {
            std::fs::create_dir_all(folder.join(name(text)).join("projects")).unwrap();
        }
        std::fs::write(folder.join(name("boardsim-usual-GONE")), "a file").unwrap();
        sweep(&folder, REST);
        assert!(removed.iter().all(|text| folder.join(name(text)).exists()), "they are new");
        sweep(&folder, Duration::ZERO);
        for text in kept {
            assert!(folder.join(name(text)).exists(), "{text}");
        }
        assert!(folder.join(name("boardsim-usual-GONE")).exists());
        for text in removed {
            assert!(!folder.join(name(text)).exists(), "{text}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
