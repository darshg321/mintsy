//! The tree has to behave as a real file system does, so both get the same orders and are asked the same questions.
use super::*;

/// What one operation said, in words that both can say.
fn said<T: std::fmt::Debug>(result: Result<T>) -> String {
    match result {
        Ok(value) => format!("{value:?}"),
        Err(error) => format!("{:?}", error.kind()),
    }
}
fn listed(names: impl Iterator<Item = (OsString, bool)>) -> String {
    let mut names: Vec<_> = names.collect();
    names.sort();
    format!("{names:?}")
}

macro_rules! orders {
    ($fs:path, $root:expr, $said:expr) => {{
        use $fs as fs;
        let at = |inside: &str| $root.join(inside);
        let mut say = |what: &str, result: String| $said.push(format!("{what}: {result}"));
        say("write without folder", said(fs::write(at("a/b.txt"), "one")));
        say("make", said(fs::create_dir_all(at("a/deep/er"))));
        say("make again", said(fs::create_dir_all(at("a/deep"))));
        say("write", said(fs::write(at("a/b.txt"), "one")));
        say("write over", said(fs::write(at("a/b.txt"), "other")));
        say("write a folder", said(fs::write(at("a/deep"), "x")));
        say("write below a file", said(fs::write(at("a/b.txt/c"), "x")));
        say("make a file", said(fs::create_dir_all(at("a/b.txt"))));
        say("make below a file", said(fs::create_dir_all(at("a/b.txt/c"))));
        say("read", said(fs::read_to_string(at("a/./deep/../b.txt"))));
        say("read bytes", said(fs::read(at("a/b.txt"))));
        say("read a folder", said(fs::read(at("a"))));
        say("read nothing", said(fs::read(at("a/none"))));
        say("read below a file", said(fs::read(at("a/b.txt/c"))));
        say("write no text", said(fs::write(at("a/raw"), [0xff, 0xfe])));
        say("read no text", said(fs::read_to_string(at("a/raw"))));
        say("copy", said(fs::copy(at("a/b.txt"), at("a/deep/er/b2.txt"))));
        say("copy nothing", said(fs::copy(at("a/none"), at("a/x"))));
        let list = |folder: &str| match fs::read_dir(at(folder)) {
            Ok(items) => {
                listed(items.map(|item| item.unwrap()).map(|item| (item.file_name(), item.file_type().unwrap().is_dir())))
            }
            Err(error) => format!("{:?}", error.kind()),
        };
        say("list", list("a"));
        say("list a file", list("a/b.txt"));
        say("list nothing", list("none"));
        let meta = fs::metadata(at("a/b.txt")).unwrap();
        say("size", format!("{} {} {}", meta.len(), meta.is_file(), meta.is_dir()));
        say("saved", format!("{}", meta.modified().unwrap() > SystemTime::UNIX_EPOCH));
        say("size of nothing", said(fs::metadata(at("none")).map(|meta| meta.len())));
        say("rename onto", said(fs::rename(at("a/raw"), at("a/b.txt"))));
        say("rename nothing", said(fs::rename(at("a/raw"), at("a/raw2"))));
        say("rename into nothing", said(fs::rename(at("a/b.txt"), at("none/b.txt"))));
        say("rename file onto folder", said(fs::rename(at("a/b.txt"), at("a/deep"))));
        say("rename into itself", said(fs::rename(at("a"), at("a/deep/a"))));
        say("make other", said(fs::create_dir_all(at("full/of"))));
        say("rename onto a full folder", said(fs::rename(at("a/deep"), at("full"))));
        say("rename onto an empty folder", said(fs::rename(at("a/deep"), at("full/of"))));
        say("moved", said(fs::read_to_string(at("full/of/er/b2.txt"))));
        say("list after", list("a"));
        say("delete a folder as a file", said(fs::remove_file(at("full"))));
        say("delete a file as a folder", said(fs::remove_dir_all(at("a/b.txt"))));
        say("delete", said(fs::remove_file(at("a/b.txt"))));
        say("delete again", said(fs::remove_file(at("a/b.txt"))));
        say("delete all", said(fs::remove_dir_all(at("full"))));
        say("list deleted", list("full/of"));
        {
            let mut file = fs::File::create(at("a/piece")).unwrap();
            file.write_all(b"one ").unwrap();
            file.write_all(b"two").unwrap();
        }
        say("pieces", said(fs::read_to_string(at("a/piece"))));
        let mut text = String::new();
        fs::File::open(at("a/piece")).unwrap().read_to_string(&mut text).unwrap();
        say("open", text);
        say("open nothing", said(fs::File::open(at("none")).map(|_| ())));
        say("exists", format!("{} {}", fs::metadata(at("a")).is_ok(), fs::metadata(at("b")).is_ok()));
    }};
}

#[test]
fn it_behaves_like_the_file_system_of_a_computer() {
    let real = std::env::temp_dir().join(format!("boardsim-host-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&real);
    std::fs::create_dir_all(&real).unwrap();
    let (mut computer, mut memory): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    orders!(std::fs, real, computer);
    std::fs::remove_dir_all(&real).unwrap();
    let place = PathBuf::from("/like-a-computer");
    create_dir_all(&place).unwrap();
    orders!(super, place, memory);
    assert!(computer.len() > 40);
    for (computer, memory) in computer.iter().zip(&memory) {
        assert_eq!(memory, computer);
    }
}

#[test]
fn what_was_written_can_be_carried_away_once() {
    let folder = Path::new("/carried");
    place("/carried/there.bin", &b"packed"[..], Some(Duration::from_secs(7)));
    assert_eq!(read("/carried/there.bin").unwrap(), b"packed");
    assert_eq!(metadata("/carried/there.bin").unwrap().modified().unwrap(), SystemTime::UNIX_EPOCH + Duration::from_secs(7));
    assert_eq!(changes(&[folder]), [], "what comes from the storage is no news for it");
    write("/carried/new", "x").unwrap();
    remove_file("/carried/there.bin").unwrap();
    let changed = changes(&[folder]);
    assert!(matches!(&changed[0], (path, Change::File { bytes, .. }) if path.ends_with("new") && bytes == b"x"), "{changed:?}");
    assert_eq!(changed[1], (folder.join("there.bin"), Change::Gone));
    assert_eq!(changes(&[folder]), []);
}

#[test]
fn paths_are_plain() {
    assert_eq!(absolute("x/../y//z/.").unwrap(), Path::new("/y/z"));
    assert!(absolute("").is_err());
    assert_eq!(canonicalize("/surely/not").unwrap_err().kind(), ErrorKind::NotFound);
    assert!(is_dir("/") && !is_file("/"));
}
