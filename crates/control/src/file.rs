//! What happened to a file, as a parcel: `{"file": path, "is": "folder"}`, `"removed"`, or `"file"` with "new", "length", "saved" (seconds
//! since 1970) and "pieces" (their numbers; the pieces themselves are the blobs in the same order). The scripts of the page read
//! and write the same, to keep files in the browser's storage (`web/store.js`).
use crate::parcel::Parcel;
use host::memory::Change;
use host::time::Duration;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A path as somebody types it: `~` at its start is the home folder, also when nothing follows.
pub fn expand(path: &str) -> PathBuf {
    if path == "~" { host::home_dir().unwrap_or_else(|| path.into()) } else { kicad::expand_home(path) }
}

pub fn pack(path: &Path, change: Change) -> Parcel {
    let mut parcel = Parcel::new(json!({ "file": path }));
    match change {
        Change::Folder => parcel.head["is"] = json!("folder"),
        Change::Gone => parcel.head["is"] = json!("removed"),
        Change::File { new, length, saved, pieces } => {
            let (numbers, blobs) = pieces.into_iter().unzip::<u32, Vec<u8>, Vec<_>, _>();
            let about = json!({
                "file": path, "is": "file", "new": new, "length": length, "saved": saved.as_secs_f64(), "pieces": numbers,
            });
            parcel = Parcel { head: about, blobs };
        }
    }
    parcel
}

/// `None` if it is about something else.
pub fn unpack(parcel: Parcel) -> Option<(PathBuf, Change)> {
    let Parcel { head, blobs } = parcel;
    let path = PathBuf::from(head["file"].as_str()?);
    let change = match head["is"].as_str()? {
        "folder" => Change::Folder,
        "removed" => Change::Gone,
        "file" => {
            let numbers = head["pieces"].as_array()?.iter().filter_map(Value::as_u64).map(|number| number as u32);
            Change::File {
                new: head["new"] == true,
                length: head["length"].as_u64()?,
                saved: Duration::try_from_secs_f64(head["saved"].as_f64()?).ok()?,
                pieces: numbers.zip(blobs).collect(),
            }
        }
        _ => return None,
    };
    Some((path, change))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_as_somebody_types_it() {
        let home = host::home_dir().unwrap();
        assert_eq!(["~", "~/x", "~x", "a/~"].map(expand), [home.clone(), home.join("x"), "~x".into(), "a/~".into()]);
    }

    #[test]
    fn a_change_is_the_same_after_the_way() {
        let file = Change::File {
            new: true,
            length: 70_000,
            saved: Duration::from_millis(1_798_000_000_250),
            pieces: vec![(0, vec![1; 65_536]), (1, vec![2; 4464])],
        };
        for change in [Change::Folder, Change::Gone, file] {
            let parcel = pack(Path::new("/home/x"), change.clone());
            let parcel = Parcel::unpack(&parcel.pack()).unwrap();
            assert_eq!(unpack(parcel), Some((PathBuf::from("/home/x"), change)));
        }
        assert_eq!(unpack(Parcel::new(json!({ "ask": 1 }))), None);
    }
}
