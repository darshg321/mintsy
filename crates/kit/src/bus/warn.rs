//! Warnings of a chip that has several of one kind to give.
use super::shell::Io;
use board::{Kind, Severity, Story};

/// Like `Io::warn`. `what`, "its checksum" for example, tells this one from the others: findings of one kind about one part count as the same,
/// and the first would hide all that come later. It must not be the name of a net or part.
pub fn warn_about<S: Into<Story>>(io: &mut Io, kind: Kind, what: &str, story: impl FnOnce(&str) -> S) {
    let name = std::mem::take(&mut io.common.reference);
    io.report(Severity::Warning, kind, &[&name, what], || story(&name));
    io.common.reference = name;
}
