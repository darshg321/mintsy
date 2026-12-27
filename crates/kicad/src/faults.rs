//! The fault language: `swap U2.13 U2.14`, `cut U2.1`, `short /SCL GND`, `value R23 10k`, `remove R19`,
//! `move ESC1.M1 J2.4`.
use anyhow::{Result, bail};
use std::fmt;

/// `U2.13`: a pad of a part, or a wire of a plug-in module.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PadRef {
    pub part: String,
    pub pad: String,
}

impl PadRef {
    pub fn parse(text: &str) -> Option<Self> {
        let (part, pad) = text.split_once('.')?;
        (!part.is_empty() && !pad.is_empty()).then(|| Self { part: part.to_owned(), pad: pad.to_owned() })
    }
}

impl fmt::Display for PadRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.part, self.pad)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Exchange the nets of two pads (or the landing points of two plug wires).
    Swap(PadRef, PadRef),
    /// A broken solder joint or wire: the pad is on no net.
    Cut(PadRef),
    /// Join two nets. Each end is a net name or a pad.
    Short(String, String),
    /// Fit a different value or part.
    Value(String, String),
    Remove(String),
    /// Solder a plug's wire somewhere else: to a pad or a net.
    Move(PadRef, String),
}

const HELP: &str = "swap U2.13 U2.14 | cut U2.1 | short /SCL GND | value R23 10k | remove R19 | move ESC1.M1 J2.4";

impl Fault {
    pub fn parse(text: &str) -> Result<Self> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let pad = |word: &str| match PadRef::parse(word) {
            Some(pad) => Ok(pad),
            None => bail!("fault '{text}': '{word}' is not a pad, write it like U2.13"),
        };
        Ok(match words.as_slice() {
            ["swap", a, b] => Self::Swap(pad(a)?, pad(b)?),
            ["cut", a] => Self::Cut(pad(a)?),
            ["short", a, b] => Self::Short((*a).to_owned(), (*b).to_owned()),
            ["value", part, value @ ..] if !value.is_empty() => Self::Value((*part).to_owned(), value.join(" ")),
            ["remove", part] => Self::Remove((*part).to_owned()),
            ["move", wire, end] => Self::Move(pad(wire)?, (*end).to_owned()),
            [verb @ ("swap" | "cut" | "short" | "value" | "remove" | "move"), ..] => {
                bail!("fault '{text}': wrong number of words after '{verb}'. Examples: {HELP}")
            }
            _ => bail!("fault '{text}' is not understood. Examples: {HELP}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_documented_examples() {
        for text in HELP.split(" | ") {
            assert!(Fault::parse(text).is_ok(), "{text}");
        }
        let pad = |part: &str, pad: &str| PadRef { part: part.into(), pad: pad.into() };
        assert_eq!(Fault::parse("cut U9.A4").unwrap(), Fault::Cut(pad("U9", "A4")));
        assert_eq!(Fault::parse("value X3 DSX321G 8MHz").unwrap(), Fault::Value("X3".into(), "DSX321G 8MHz".into()));
    }

    #[test]
    fn explains_mistakes() {
        for (text, hint) in
            [("swap U2.13", "wrong number"), ("cut U2", "not a pad"), ("melt U2", "not understood"), ("", "Examples")]
        {
            let error = Fault::parse(text).unwrap_err().to_string();
            assert!(error.contains(hint), "{text}: {error}");
        }
    }
}
