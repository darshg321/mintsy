//! The documents that entries are written from: `datasheets/` in the library folder, one file for each, however many entries
//! use it.
use crate::entry::Datasheet;
use crate::sha256;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const FOLDER: &str = "datasheets";

/// Some makers serve nothing to programs that do not look like a browser.
const AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36";

/// Followed by a link: that page as it was in the year closest to this one.
const ARCHIVE: &str = "https://web.archive.org/web/2024id_/";
/// The same with the Archive's own line above it, which says what it is.
const READABLE: &str = "https://web.archive.org/web/2024/";

fn download(link: &str, to: &Path) -> Result<(), String> {
    let output = Command::new("curl")
        .args(["--silent", "--show-error", "--location", "--fail", "--max-time", "120", "--user-agent", AGENT])
        .args(["--header", "Accept: */*", "--header", "Accept-Language: en-US,en;q=0.9", "--output"])
        .arg(to)
        .arg("--")
        .arg(link)
        .output()
        .map_err(|_| "fetching needs the program curl, which is not here".to_owned())?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!("{link} does not give it: {}", String::from_utf8_lossy(&output.stderr).trim()))
}

/// How a document is on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Right,
    Missing,
    /// Another file has its name. The hash that it has.
    Other(String),
}

impl Datasheet {
    /// "Datasheet SGP40" -> "Datasheet-SGP40.pdf", for a document that has no file name yet.
    pub fn readable_name(title: &str) -> String {
        let mut name = String::new();
        for c in title.chars() {
            let keep = c.is_ascii_alphanumeric() || matches!(c, '_' | '.');
            if keep {
                name.push(c);
            } else if !name.ends_with('-') && !name.is_empty() {
                name.push('-');
            }
        }
        format!("{}.pdf", name.trim_end_matches(['-', '.']))
    }
    /// "<https://www.ti.com/lit/ds/symlink/tmp117.pdf?ts=1>" -> "tmp117"
    pub fn name_in_link(&self) -> String {
        let last = self.url.split(['?', '#']).next().and_then(|link| link.trim_end_matches('/').rsplit('/').next());
        let name = last.unwrap_or_default().trim_end_matches(".pdf").trim_end_matches(".PDF");
        if name.is_empty() { "datasheet".to_owned() } else { name.to_owned() }
    }
    /// Its name in the folder of documents.
    pub fn file_name(&self) -> String {
        if self.file.is_empty() { Self::readable_name(&self.title) } else { self.file.clone() }
    }
    /// Where it is, below one of these library folders, or should be, below the first.
    pub fn path_in(&self, roots: &[PathBuf]) -> PathBuf {
        let mut places = roots.iter().map(|root| root.join(FOLDER).join(self.file_name()));
        let first = places.next().unwrap_or_default();
        if host::fs::is_file(&first) { first } else { places.find(|place| host::fs::is_file(place)).unwrap_or(first) }
    }
    pub fn state(&self, path: &Path) -> State {
        match host::fs::read(path) {
            Err(_) => State::Missing,
            Ok(bytes) if sha256::hex(&bytes) == self.sha256 => State::Right,
            Ok(bytes) => State::Other(sha256::hex(&bytes)),
        }
    }

    /// Gets it from its link with `curl`, and keeps it only if it is the document that the entry was written from. If the maker no
    /// longer gives that one, the Internet Archive may: the hash tells whether it is the same. An entry without a hash takes what
    /// its link gives, and the hash is returned to be written down.
    pub fn fetch(&self, path: &Path) -> Result<String, String> {
        let folder = path.parent().unwrap_or(Path::new("."));
        host::fs::create_dir_all(folder).map_err(|error| format!("cannot make {}: {error}", folder.display()))?;
        let draft = folder.join(format!(".{}.new", host::process_id()));
        let get = |link: &str| download(link, &draft).and_then(|()| self.accept(&draft, path));
        let archived = || get(&format!("{ARCHIVE}{}", self.url));
        let result = if self.sha256.is_empty() {
            get(&self.url)
        } else if self.gone.is_empty() {
            get(&self.url).or_else(|why| archived().map_err(|_| why))
        } else {
            archived().or_else(|_| get(&self.url))
        };
        let _ = host::fs::remove_file(&draft);
        result.map_err(|why| format!("{why}. Or save it by hand and give it to `parts fetch` with `file`"))
    }

    /// Where people can read it: its link, or what the Internet Archive has kept of a dead one.
    pub fn link(&self) -> String {
        if self.gone.is_empty() { self.url.clone() } else { format!("{READABLE}{}", self.url) }
    }
    /// What there is to say about its link.
    pub fn remark(&self) -> Option<String> {
        let Self { url, gone, .. } = self;
        (!gone.is_empty()).then(|| {
            format!("its link was dead on {gone} ({url}): what counts is the copy saved in the library, with the same content")
        })
    }

    /// Takes a file that somebody has saved.
    pub fn accept(&self, from: &Path, to: &Path) -> Result<String, String> {
        let bytes = host::fs::read(from).map_err(|error| format!("cannot read {}: {error}", from.display()))?;
        if !bytes.starts_with(b"%PDF") {
            return Err(format!("what comes from {} is no PDF", self.url));
        }
        let hash = sha256::hex(&bytes);
        if !self.sha256.is_empty() && hash != self.sha256 {
            return Err(format!(
                "the document at {} is not the one that the entry was written from: it has the sha256 {hash}. If it is a newer \
                 revision, compare the entry with it and then write its hash down",
                self.url
            ));
        }
        let folder = to.parent().unwrap_or(Path::new("."));
        let written = host::fs::create_dir_all(folder).and_then(|()| host::fs::copy(from, to));
        written.map_err(|error| format!("cannot write {}: {error}", to.display()))?;
        Ok(hash)
    }
}

/// The text of a page, once in the order of the page and once as it is laid out, or why there is none.
pub(crate) fn text_of(file: &Path, page: u32) -> Result<[String; 2], String> {
    let read = |layout: &[&str]| {
        let page = page.to_string();
        let mut command = Command::new("pdftotext");
        command.args(["-f", &page, "-l", &page, "-enc", "UTF-8"]).args(layout).arg(file).arg("-");
        let output = command.output().map_err(|_| "the program pdftotext is not here to read the document".to_owned())?;
        if !output.status.success() {
            return Err(format!("the document has no page {page}, or pdftotext cannot read it"));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let text = [read(&[])?, read(&["-layout"])?];
    if text[0].trim().is_empty() { Err(format!("page {page} has no text, it is a picture")) } else { Ok(text) }
}
