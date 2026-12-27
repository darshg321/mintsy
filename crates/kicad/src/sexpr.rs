//! A small reader for `KiCad`'s s-expression files.
use anyhow::{Result, bail};
use std::borrow::Cow;

/// Deeper than any real file; stops a corrupt one from exhausting the stack when the tree is dropped.
const MAX_DEPTH: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node<'a> {
    Atom(Cow<'a, str>),
    List(Vec<Node<'a>>),
}

impl<'a> Node<'a> {
    pub fn as_atom(&self) -> Option<&str> {
        match self {
            Self::Atom(text) => Some(text),
            Self::List(_) => None,
        }
    }

    fn list(&self) -> &[Node<'a>] {
        match self {
            Self::Atom(_) => &[],
            Self::List(items) => items,
        }
    }

    /// The word right after the opening bracket.
    pub fn name(&self) -> &str {
        self.list().first().and_then(Node::as_atom).unwrap_or("")
    }

    /// Everything after the name.
    pub fn args(&self) -> &[Node<'a>] {
        self.list().get(1..).unwrap_or(&[])
    }

    pub fn arg(&self, index: usize) -> Option<&str> {
        self.args().get(index).and_then(Node::as_atom)
    }

    pub fn number(&self, index: usize) -> Option<f64> {
        self.arg(index)?.parse().ok()
    }

    pub fn children<'n>(&'n self, name: &'n str) -> impl Iterator<Item = &'n Node<'a>> {
        self.args().iter().filter(move |node| matches!(node, Node::List(_)) && node.name() == name)
    }

    pub fn child<'n>(&'n self, name: &'n str) -> Option<&'n Node<'a>> {
        self.children(name).next()
    }

    /// First argument of the child list called `name`: `(ref "U1")` -> `U1`.
    pub fn text<'n>(&'n self, name: &'n str) -> Option<&'n str> {
        self.child(name)?.arg(0)
    }
}

/// Parses one top-level expression.
pub fn parse(text: &str) -> Result<Node<'_>> {
    let bytes = text.as_bytes();
    let mut open: Vec<Vec<Node>> = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let node = match bytes[at] {
            b if b.is_ascii_whitespace() => {
                at += 1;
                continue;
            }
            b'(' => {
                if open.len() >= MAX_DEPTH {
                    bail!("brackets nested deeper than {MAX_DEPTH} at byte {at}");
                }
                open.push(Vec::new());
                at += 1;
                continue;
            }
            b')' => {
                at += 1;
                match open.pop() {
                    Some(items) => Node::List(items),
                    None => bail!("unexpected ')' at byte {}", at - 1),
                }
            }
            b'"' => {
                let (string, end) = quoted(text, at + 1)?;
                at = end;
                Node::Atom(string)
            }
            _ => {
                let start = at;
                while at < bytes.len() && !bytes[at].is_ascii_whitespace() && !matches!(bytes[at], b'(' | b')' | b'"') {
                    at += 1;
                }
                Node::Atom(Cow::Borrowed(&text[start..at]))
            }
        };
        match open.last_mut() {
            Some(parent) => parent.push(node),
            None if matches!(node, Node::List(_)) => return Ok(node),
            None => bail!("expected '(' at the start of the file"),
        }
    }
    bail!("file ends inside an expression")
}

/// Reads a string whose opening quote is just before `start`; returns it and the byte after the closing quote.
fn quoted(text: &str, start: usize) -> Result<(Cow<'_, str>, usize)> {
    let bytes = text.as_bytes();
    let mut at = start;
    let mut unescaped: Option<String> = None;
    let mut copied = start;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                let tail = &text[copied..at];
                let string = match unescaped {
                    Some(mut head) => {
                        head.push_str(tail);
                        Cow::Owned(head)
                    }
                    None => Cow::Borrowed(tail),
                };
                return Ok((string, at + 1));
            }
            b'\\' => {
                let out = unescaped.get_or_insert_with(String::new);
                out.push_str(&text[copied..at]);
                let Some(escaped) = text[at + 1..].chars().next() else { break };
                out.push(match escaped {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    other => other,
                });
                at += 1 + escaped.len_utf8();
                copied = at;
            }
            _ => at += 1,
        }
    }
    bail!("string starting at byte {} never ends", start - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lists_atoms_and_escapes() {
        let node = parse(r#"(net (code 1) (name "a \"b\" Ω\\") (at 1.5 -2))"#).unwrap();
        assert_eq!(node.name(), "net");
        assert_eq!(node.text("code"), Some("1"));
        assert_eq!(node.text("name"), Some(r#"a "b" Ω\"#));
        assert_eq!(node.child("at").and_then(|at| at.number(1)), Some(-2.0));
        assert_eq!(node.text("missing"), None);
    }

    #[test]
    fn rejects_broken_files() {
        for bad in ["", "(a", "a", ")", "(a \"b", "(a \"b\\", &"(".repeat(10_000)] {
            assert!(parse(bad).is_err(), "{bad:.20}");
        }
    }
}
