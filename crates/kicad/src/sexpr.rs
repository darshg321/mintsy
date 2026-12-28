//! A small reader for `KiCad`'s s-expression files.
//!
//! A file becomes one flat list of entries, in the order of the text; a bracket knows where its content ends. Board files have
//! millions of brackets, and this takes no allocation for any of them.
use anyhow::{Result, bail};
use std::borrow::Cow;

/// Deeper than any real file; a corrupt one ends here.
const MAX_DEPTH: usize = 256;

#[derive(Debug, Clone, Copy)]
enum Entry {
    /// The text between these two bytes.
    Atom(u32, u32),
    /// The same, in quotes.
    Quoted(u32, u32),
    /// A quoted text with escapes: byte of the quote, and index into `Tree::strings`.
    Escaped(u32, u32),
    /// Byte of the bracket, and the first entry after its content.
    List(u32, u32),
}

/// A file that was read. `root` is its one expression.
#[derive(Debug)]
pub struct Tree<'a> {
    text: &'a str,
    entries: Vec<Entry>,
    strings: Vec<String>,
}

/// A place in a `Tree`: a bracket with its content, or a word.
#[derive(Debug, Clone, Copy)]
pub struct Node<'a> {
    tree: &'a Tree<'a>,
    at: u32,
}

impl<'a> Node<'a> {
    fn entry(self) -> Entry {
        self.tree.entries[self.at as usize]
    }

    /// The word itself; `None` for a bracket.
    pub fn as_atom(self) -> Option<&'a str> {
        match self.entry() {
            Entry::Atom(start, end) | Entry::Quoted(start, end) => self.tree.text.get(start as usize..end as usize),
            Entry::Escaped(_, index) => self.tree.strings.get(index as usize).map(String::as_str),
            Entry::List(..) => None,
        }
    }

    pub fn is_list(self) -> bool {
        matches!(self.entry(), Entry::List(..))
    }

    /// A word without quotes: a keyword of the format, never a name somebody chose.
    pub fn is_keyword(self, word: &str) -> bool {
        matches!(self.entry(), Entry::Atom(..)) && self.as_atom() == Some(word)
    }

    /// The word right after the opening bracket.
    pub fn name(self) -> &'a str {
        match self.entry() {
            Entry::List(_, end) if self.at + 1 < end => Node { tree: self.tree, at: self.at + 1 }.as_atom().unwrap_or(""),
            _ => "",
        }
    }

    /// Everything after the name.
    pub fn args(self) -> Args<'a> {
        let end = if let Entry::List(_, end) = self.entry() { end } else { 0 };
        let mut args = Args { tree: self.tree, at: self.at + 1, end };
        args.next();
        args
    }

    pub fn arg(self, index: usize) -> Option<&'a str> {
        self.args().nth(index)?.as_atom()
    }

    pub fn number(self, index: usize) -> Option<f64> {
        let text = self.arg(index)?;
        decimal(text).or_else(|| text.parse().ok().filter(|number: &f64| number.is_finite()))
    }

    pub fn children(self, name: &str) -> impl Iterator<Item = Node<'a>> {
        self.args().filter(move |node| node.is_list() && node.name() == name)
    }

    pub fn child(self, name: &str) -> Option<Node<'a>> {
        self.children(name).next()
    }

    /// First argument of the child list called `name`: `(ref "U1")` -> `U1`.
    pub fn text(self, name: &str) -> Option<&'a str> {
        self.child(name)?.arg(0)
    }

    /// A switch, in all the ways `KiCad` has written them: `(hide yes)`, `(hide)` and the bare word `hide`.
    pub fn flag(self, name: &str) -> Option<bool> {
        self.args().find_map(|node| {
            if node.is_list() && node.name() == name {
                Some(!matches!(node.arg(0), Some("no" | "false")))
            } else {
                node.is_keyword(name).then_some(true)
            }
        })
    }

    /// Line of the file it starts on, counted from 1.
    pub fn line(self) -> usize {
        let (Entry::Atom(start, _) | Entry::Quoted(start, _) | Entry::Escaped(start, _) | Entry::List(start, _)) = self.entry();
        line(self.tree.text, start as usize)
    }
}

/// The nodes in a bracket, one after the other.
#[derive(Debug, Clone)]
pub struct Args<'a> {
    tree: &'a Tree<'a>,
    at: u32,
    end: u32,
}

impl<'a> Iterator for Args<'a> {
    type Item = Node<'a>;

    fn next(&mut self) -> Option<Node<'a>> {
        if self.at >= self.end {
            return None;
        }
        let node = Node { tree: self.tree, at: self.at };
        self.at = if let Entry::List(_, end) = node.entry() { end } else { self.at + 1 };
        Some(node)
    }
}

impl Tree<'_> {
    pub fn root(&self) -> Node<'_> {
        Node { tree: self, at: 0 }
    }
}

/// "-12.345", as nearly every number in these files is written. With at most 15 digits both parts of the division are exact, so
/// the result is the same as that of the slower general way.
fn decimal(text: &str) -> Option<f64> {
    const POWERS: [f64; 16] = [1.0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15];
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || digits.len() > 16 {
        return None;
    }
    let (mut value, mut count, mut point) = (0_u64, 0, None);
    for byte in digits.bytes() {
        match byte {
            b'0'..=b'9' => {
                value = value * 10 + u64::from(byte - b'0');
                count += 1;
            }
            b'.' if point.is_none() => point = Some(count),
            _ => return None,
        }
    }
    let decimals = point.map_or(0, |point| count - point);
    let value = (count > 0 && count <= 15).then(|| value as f64 / POWERS[decimals])?;
    Some(if digits.len() < text.len() { -value } else { value })
}

fn line(text: &str, at: usize) -> usize {
    text.as_bytes().iter().take(at).filter(|byte| **byte == b'\n').count() + 1
}

/// Parses one top-level expression.
pub fn parse(text: &str) -> Result<Tree<'_>> {
    let bytes = text.as_bytes();
    if u32::try_from(bytes.len()).is_err() {
        bail!("the file is larger than 4 GB");
    }
    // KiCad 8 and later put a line break and tabs around most brackets, earlier versions a space
    let mut entries = Vec::with_capacity(bytes.len() / 10);
    let mut strings = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b if b.is_ascii_whitespace() => {
                at += 1;
            }
            b'(' => {
                if open.len() >= MAX_DEPTH {
                    bail!("line {}: brackets nested deeper than {MAX_DEPTH}", line(text, at));
                }
                open.push(entries.len());
                entries.push(Entry::List(at as u32, 0));
                at += 1;
            }
            b')' => {
                let Some(start) = open.pop() else { bail!("line {}: ')' without a '('", line(text, at)) };
                let end = entries.len() as u32;
                if let Some(Entry::List(_, content)) = entries.get_mut(start) {
                    *content = end;
                }
                at += 1;
                if open.is_empty() {
                    // never leave out the rest of a file without a word
                    if let Some(more) = text[at..].find(|c: char| !c.is_whitespace() && c != '\0') {
                        bail!(
                            "line {}: the file goes on after its last bracket: there is a ')' too many before",
                            line(text, at + more)
                        );
                    }
                    return Ok(Tree { text, entries, strings });
                }
            }
            _ if open.is_empty() => bail!("line {}: expected '(' at the start of the file", line(text, at)),
            b'"' => {
                let (string, end) = quoted(text, at + 1)?;
                entries.push(match string {
                    Cow::Borrowed(_) => Entry::Quoted(at as u32 + 1, end as u32 - 1),
                    Cow::Owned(string) => {
                        strings.push(string);
                        Entry::Escaped(at as u32, strings.len() as u32 - 1)
                    }
                });
                at = end;
            }
            _ => {
                let start = at;
                if bytes[at - 1] == b')' {
                    // KiCad 9 wrote "(curved_edges no)filter_ratio 0.9)" for a while: the bracket is missing, and it reads that too
                    open.push(entries.len());
                    entries.push(Entry::List(at as u32, 0));
                }
                while at < bytes.len() && !bytes[at].is_ascii_whitespace() && !matches!(bytes[at], b'(' | b')' | b'"') {
                    at += 1;
                }
                entries.push(Entry::Atom(start as u32, at as u32));
            }
        }
    }
    match open.last().map(|start| entries[*start]) {
        Some(Entry::List(start, _)) => {
            bail!("the file is cut off: the bracket opened in line {} is never closed", line(text, start as usize))
        }
        _ => bail!("the file is empty"),
    }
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
    bail!("the file is cut off: the text that starts in line {} never ends", line(text, start))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lists_atoms_and_escapes() {
        let tree = parse(r#"(net (code 1) (name "a \"b\" Ω\\") () (at 1.5 -2) tail)"#).unwrap();
        let node = tree.root();
        assert_eq!(node.name(), "net");
        assert_eq!(node.text("code"), Some("1"));
        assert_eq!(node.text("name"), Some(r#"a "b" Ω\"#));
        assert_eq!(node.child("at").and_then(|at| at.number(1)), Some(-2.0));
        assert_eq!(node.text("missing"), None);
        assert_eq!((node.args().count(), node.arg(4), node.arg(5)), (5, Some("tail"), None));
        let empty = node.args().nth(2).unwrap();
        assert_eq!((empty.name(), empty.args().count()), ("", 0));
    }

    #[test]
    fn numbers_are_the_same_the_fast_way() {
        let mut state = 1_u64;
        for _ in 0..20_000 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let (value, decimals) = ((state >> 20) as i64 % 1_000_000_000_000, (state >> 8) % 10);
            let text =
                format!("{}.{:0width$}", value / 1_000_000, value.abs() % 10_i64.pow(decimals as u32), width = decimals as usize);
            assert_eq!(decimal(&text), text.parse().ok(), "{text}");
        }
        for text in ["-0.05", ".5", "7", "-3.", "123456789012345"] {
            assert_eq!(decimal(text), text.parse().ok(), "{text}");
        }
        for other in ["", "-", ".", "1e3", "--1", "1.2.3", "+1", "nan", "1234567890.1234567", "12 "] {
            assert_eq!(decimal(other), None, "{other}");
        }
    }

    #[test]
    fn reads_every_spelling_of_a_switch() {
        let tree = parse(r#"(pin hide (a yes) (b no) (c) "d" (e false))"#).unwrap();
        let flags = ["hide", "a", "b", "c", "d", "e", "f"].map(|name| tree.root().flag(name));
        assert_eq!(flags, [Some(true), Some(true), Some(false), Some(true), None, Some(false), None]);
    }

    #[test]
    fn a_bracket_that_kicad_forgot_is_put_back() {
        let tree = parse("(a (b (c no)d 0.9)) (e 1))\n\0").unwrap();
        let node = tree.root();
        assert_eq!(node.child("b").and_then(|b| b.child("d")).and_then(|d| d.number(0)), Some(0.9));
        assert_eq!(node.text("e"), Some("1"));
    }

    #[test]
    fn broken_files_name_the_line() {
        for (bad, why) in [
            ("", "empty"),
            ("(a\n(b", "opened in line 2"),
            ("\na", "line 2"),
            (")", "without"),
            ("(a\n\"b", "starts in line 2"),
            ("(a \"b\\", "never ends"),
            (&"(".repeat(10_000), "deeper"),
            ("(a (b))\n\n(c)", "line 3: the file goes on"),
        ] {
            let error = parse(bad).unwrap_err().to_string();
            assert!(error.contains(why), "{bad:.20}: {error}");
        }
    }
}
