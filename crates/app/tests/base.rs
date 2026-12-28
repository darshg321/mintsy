//! The program itself knows no chip: whatever is in `library/models` comes from there, the data of the processors included.
#![allow(clippy::unwrap_used)]
use std::path::{Path, PathBuf};

fn files(folder: &Path, found: &mut Vec<PathBuf>) {
    for item in std::fs::read_dir(folder).unwrap().flatten() {
        if item.path().is_dir() { files(&item.path(), found) } else { found.push(item.path()) }
    }
}

#[test]
fn the_program_contains_no_model_of_the_library() {
    let program = std::fs::read(env!("CARGO_BIN_EXE_boardsim")).unwrap();
    let has = |wanted: &[u8]| program.windows(wanted.len()).any(|bytes| bytes == wanted);
    assert!(has(b"Runs KiCad boards"), "this looks at the program");
    let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../library/models");
    let mut data = Vec::new();
    for model in std::fs::read_dir(models).unwrap().flatten() {
        let name = model.file_name().into_string().unwrap();
        assert!(!has(format!("boardsim_module_{name}").as_bytes()), "{name} is linked into the program");
        for folder in ["rom", "data"].map(|folder| model.path().join(folder)).iter().filter(|folder| folder.is_dir()) {
            files(folder, &mut data);
        }
    }
    let large: Vec<_> =
        data.iter().map(|file| (file, std::fs::read(file).unwrap())).filter(|(_, data)| data.len() > 10_000).collect();
    assert!(large.len() >= 2, "the boot ROM of the ESP32-S3 and the chip database of the iCE40: {data:?}");
    for (file, data) in large {
        // the first piece that is no filler
        let piece = data[data.len() / 2..].windows(48).find(|piece| piece.iter().any(|byte| *byte != piece[0])).unwrap();
        assert!(!has(piece), "{} is in the program", file.display());
    }
}
