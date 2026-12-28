//! An entry as it stands, with its mistakes: for whoever writes it.
use crate::entry::Entry;
use crate::head::{Head, Problem};
use crate::{models, problems};

#[derive(Debug, Clone)]
pub struct Draft {
    pub entry: Entry,
    pub text: String,
    /// All of them, held against the model if that can be loaded.
    pub problems: Vec<Problem>,
}

impl Head {
    /// `Err` if the file is no entry at all: not there, or no TOML with the fields that every entry has.
    pub fn draft(&self) -> Result<Draft, Problem> {
        let text = std::fs::read_to_string(&self.path).map_err(|error| Problem {
            file: self.file.clone(),
            message: format!("cannot be read: {error}"),
            ..Problem::default()
        })?;
        let mut entry = Entry::parse(&text, &self.file)?;
        (entry.id, entry.category) = (self.id.clone(), self.category.clone());
        (entry.file, entry.user) = (self.file.clone(), self.user);
        let mut draft = Draft { entry, text, problems: Vec::new() };
        // the entry is only held against models that are in memory
        draft.models().iter().for_each(|model| _ = models::need(model));
        draft.problems = problems(&draft.entry, &draft.text);
        Ok(draft)
    }
}

impl Draft {
    /// The models that it names.
    pub fn models(&self) -> Vec<String> {
        let own = self.entry.matches.iter().map(|own| &own.model);
        let mut models: Vec<String> =
            std::iter::once(&self.entry.model).chain(own).filter(|name| !name.is_empty()).cloned().collect();
        models.sort();
        models.dedup();
        models
    }

    /// Writes the hash of a document that has just been fetched into the file. `number`: which `[[datasheet]]`.
    pub fn note_hash(&self, head: &Head, number: usize, hash: &str) -> Result<(), String> {
        let text = with_hash(&self.text, number, hash)
            .ok_or_else(|| format!("write `sha256 = \"{hash}\"` into the [[datasheet]] in {}", head.path.display()))?;
        std::fs::write(&head.path, text).map_err(|error| format!("cannot write {}: {error}", head.path.display()))
    }
}

/// The text with the hash in this `[[datasheet]]`; everything else stays as somebody wrote it.
fn with_hash(text: &str, number: usize, hash: &str) -> Option<String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let is_table = |line: &String| line.trim_start().starts_with('[');
    let start = lines.iter().enumerate().filter(|(_, line)| line.trim_start().starts_with("[[datasheet]]")).nth(number)?.0;
    let end = lines[start + 1..].iter().position(is_table).map_or(lines.len(), |length| start + 1 + length);
    let key = |line: &String| line.split('=').next().map(|key| key.trim().to_owned()).unwrap_or_default();
    let new = format!("sha256 = \"{hash}\"");
    if let Some(at) = (start..end).find(|at| key(&lines[*at]) == "sha256") {
        lines[at] = new;
    } else {
        let after = (start..end).rfind(|at| !lines[*at].trim().is_empty())?;
        lines.insert(after + 1, new);
    }
    Some(lines.join("\n") + "\n")
}

#[cfg(test)]
mod tests {
    use super::with_hash;

    #[test]
    fn a_hash_is_written_where_it_belongs() {
        let text = "name = \"X\"\n\n[[datasheet]]\ntitle = \"A\"\nurl = \"u\"\n\n[[datasheet]]\ntitle = \"B\"\nsha256 = \"\"  # `parts fetch`\nurl = \"v\"\n\n[rules]\n";
        assert_eq!(with_hash(text, 0, "12").unwrap(), text.replace("url = \"u\"\n", "url = \"u\"\nsha256 = \"12\"\n"));
        assert_eq!(with_hash(text, 1, "34").unwrap(), text.replace("sha256 = \"\"  # `parts fetch`", "sha256 = \"34\""));
        assert_eq!(with_hash(text, 2, "56"), None);
    }
}
