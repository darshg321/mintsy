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
        let mut both = fs::OpenOptions::new();
        both.read(true).write(true).truncate(false);
        say("open to write nothing", said(both.open(at("a/image")).map(|_| ())));
        let mut image = both.create(true).open(at("a/image")).unwrap();
        image.set_len(300_000).unwrap();
        for (at, byte) in [(65_530, 1_u8), (199_990, 2), (299_995, 3)] {
            image.seek(SeekFrom::Start(at)).unwrap();
            image.write_all(&[byte; 10]).unwrap();
        }
        say("image", said(image.metadata().map(|meta| meta.len())));
        say("from the end", said(image.seek(SeekFrom::End(-12))));
        let mut end = Vec::new();
        image.read_to_end(&mut end).unwrap();
        say("the end", format!("{end:?} {:?}", image.stream_position().unwrap()));
        say("before the start", said(image.seek(SeekFrom::Current(-1_000_000))));
        image.set_len(199_995).unwrap();
        image.set_len(200_005).unwrap();
        let whole = fs::read(at("a/image")).unwrap();
        let places: Vec<_> = (0..).zip(&whole).filter(|(_, byte)| **byte != 0).collect();
        say("image as a file", format!("{} {places:?}", whole.len()));
        fs::remove_file(at("a/image")).unwrap();
        say("write what is deleted", said(image.write_all(b"x")));
        say("still gone", format!("{}", fs::metadata(at("a/image")).is_ok()));
        let append = || fs::File::options().create(true).append(true).open(at("a/log"));
        append().unwrap().write_all(b"one").unwrap();
        append().unwrap().write_all(b" two").unwrap();
        say("appended", said(fs::read_to_string(at("a/log"))));
        let (first, second) = (append().unwrap(), append().unwrap());
        say("lock", format!("{} {} {}", first.try_lock().is_ok(), first.try_lock().is_ok(), second.try_lock().is_ok()));
        drop(first);
        say("lock after that", second.try_lock().is_ok().to_string());
        say("make one", said(fs::create_dir(at("a/one"))));
        say("make one again", said(fs::create_dir(at("a/one"))));
        say("make one in nothing", said(fs::create_dir(at("none/one"))));
        say("make one in a file", said(fs::create_dir(at("a/log/one"))));
        say("delete a full folder", said(fs::remove_dir(at("a"))));
        say("delete an empty folder", said(fs::remove_dir(at("a/one"))));
        say("delete a missing folder", said(fs::remove_dir(at("a/one"))));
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

/// Carries the changes below a folder to another one, as the page does with the storage of the browser.
fn carry(from: &Path, to: &Path) -> Vec<(PathBuf, Change)> {
    let changes = changes(&[from]);
    for (path, change) in &changes {
        apply(to.join(path.strip_prefix(from).unwrap()), change.clone());
    }
    changes
}

#[test]
fn what_was_written_can_be_carried_away_once() {
    let (here, there) = (Path::new("/carried"), Path::new("/carried-to"));
    place("/carried/with-the-program", &b"packed"[..]);
    assert_eq!(read("/carried/with-the-program").unwrap(), b"packed");
    assert_eq!(carry(here, there), [], "what comes with the program is no news");

    create_dir_all("/carried/empty").unwrap();
    write("/carried/image", vec![1; 3 * PIECE + 5]).unwrap();
    write("/carried/short", "x").unwrap();
    assert_eq!(carry(here, there).len(), 3);
    assert!(is_dir("/carried-to/empty"));
    assert_eq!(read("/carried-to/image").unwrap(), vec![1; 3 * PIECE + 5]);
    let saved = |path: &str| metadata(path).unwrap().modified().unwrap();
    assert_eq!(saved("/carried-to/image"), saved("/carried/image"));
    assert_eq!(changes(&[there]), [], "what was carried is no news where it arrives");

    // one sector of a flash chip: one piece
    let mut image = OpenOptions::new().write(true).open("/carried/image").unwrap();
    image.seek(SeekFrom::Start(2 * PIECE as u64 + 100)).unwrap();
    image.write_all(&[7; 256]).unwrap();
    remove_file("/carried/short").unwrap();
    let news = carry(here, there);
    assert!(matches!(&news[0].1, Change::File { new: false, pieces, .. } if pieces.len() == 1 && pieces[0].0 == 2), "{news:?}");
    assert_eq!(news[1], (here.join("short"), Change::Gone));
    assert_eq!(read("/carried-to/image").unwrap(), read("/carried/image").unwrap());
    assert!(!exists("/carried-to/short"));

    let paths = |all: Vec<(PathBuf, Change)>| all.into_iter().map(|(path, _)| path).collect::<Vec<_>>();
    let all =
        ["", "empty", "image", "with-the-program"].map(|name| if name.is_empty() { here.to_owned() } else { here.join(name) });
    assert_eq!(paths(everything(&[here])), all);

    image.set_len(10).unwrap();
    rename("/carried/image", "/carried/other").unwrap();
    carry(here, there);
    assert_eq!((read("/carried-to/other").unwrap(), exists("/carried-to/image")), (vec![1; 10], false));
    assert_eq!(carry(here, there), []);
}

#[test]
fn a_card_of_gigabytes_takes_only_what_is_on_it() {
    let mut card = File::create("/card.img").unwrap();
    card.set_len(32 << 30).unwrap();
    card.seek(SeekFrom::Start(31 << 30)).unwrap();
    card.write_all(b"far away").unwrap();
    let mut text = [0; 10];
    card.seek(SeekFrom::Current(-8)).unwrap();
    card.read_exact(&mut text).unwrap();
    assert_eq!(&text, b"far away\0\0");
    assert_eq!(metadata("/card.img").unwrap().len(), 32 << 30);
}

#[test]
fn paths_are_plain() {
    assert_eq!(absolute("x/../y//z/.").unwrap(), Path::new("/y/z"));
    assert!(absolute("").is_err());
    assert_eq!(canonicalize("/surely/not").unwrap_err().kind(), ErrorKind::NotFound);
    assert!(is_dir("/") && !is_file("/"));
}
