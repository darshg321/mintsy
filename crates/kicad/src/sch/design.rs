//! All pages of a schematic and the sheets that show them. A page may be shown several times, with other references each time.
use super::bus::Aliases;
use super::page::{Attributes, Instance, Page, Placed, Power, Symbol, Variant};
use super::project::{Project, Top};
use super::text::{compare, escape_net, expand, unescape};
use anyhow::{Context, Result, bail};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};

/// More than any real design; a damaged one could describe billions.
const MAX_SHEETS: usize = 10_000;
/// How deep texts may refer to each other.
const MAX_DEPTH: u32 = 10;

#[derive(Debug)]
pub struct Design {
    pub pages: Vec<Page>,
    /// The files they were read from.
    pub files: Vec<File>,
    /// In the order of their page numbers.
    pub sheets: Vec<Sheet>,
    pub aliases: Aliases,
    pub project: Project,
    file: PathBuf,
    variant: Option<String>,
    /// What is missing or was not understood.
    pub notes: Vec<String>,
}

#[derive(Debug)]
pub struct File {
    pub path: PathBuf,
    pub text: String,
}

/// A page at one place of the hierarchy.
#[derive(Debug)]
pub struct Sheet {
    pub page: usize,
    pub parent: Option<usize>,
    /// Which box of the parent's page it is.
    drawn: usize,
    /// "/" and the identifiers of all sheets down to this one.
    uuids: String,
    /// The same with names, as net names have it: "/Power/USB/".
    pub name: String,
    pub number: String,
    pub depth: usize,
    /// Of this sheet and all above it.
    pub attributes: Attributes,
    /// Reference and unit of each symbol of the page.
    pub symbols: Vec<(String, u32)>,
}

/// What a text belongs to, and so what `${VALUE}` in it means.
#[derive(Debug, Clone, Copy)]
pub enum Scope {
    Symbol(usize, usize),
    Sheet(usize),
}

/// Without "." and "..", and without following links.
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

fn read(path: &Path) -> Result<(Page, File)> {
    let bytes = host::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let text = String::from_utf8(bytes).unwrap_or_else(|bytes| String::from_utf8_lossy(bytes.as_bytes()).into_owned());
    let page = Page::parse(&text).with_context(|| format!("cannot understand {}", path.display()))?;
    Ok((page, File { path: path.to_owned(), text }))
}

/// A name that no part and no sheet knows is a slip, not a variant without differences.
fn check_variant(name: &str, pages: &[Page], project: &Project) -> Result<()> {
    let symbols = pages.iter().flat_map(|page| page.symbols.iter().flat_map(|symbol| &symbol.instances));
    let sheets = pages.iter().flat_map(|page| page.sheets.iter().flat_map(|sheet| &sheet.instances));
    let used = symbols.chain(sheets).flat_map(|instance| &instance.variants).map(|variant| variant.name.as_str());
    let known: BTreeSet<&str> = used.chain(project.variants.iter().map(String::as_str)).collect();
    if known.contains(name) {
        return Ok(());
    }
    let known: Vec<&str> = known.into_iter().collect();
    bail!("the schematic has no variant '{name}'; it has {}", if known.is_empty() { "none".to_owned() } else { known.join(", ") })
}

/// Collects pages while going down the hierarchy.
struct Loader {
    project: Project,
    pages: Vec<Page>,
    texts: Vec<File>,
    files: HashMap<PathBuf, usize>,
    sheets: Vec<Sheet>,
    notes: Vec<String>,
}

impl Loader {
    fn page(&mut self, path: &Path) -> Result<usize> {
        if let Some(page) = self.files.get(path) {
            return Ok(*page);
        }
        let (page, file) = read(path)?;
        self.texts.push(file);
        self.notes.extend(page.notes.iter().map(|note| format!("{}: {note}", path.display())));
        self.files.insert(path.to_owned(), self.pages.len());
        self.pages.push(page);
        Ok(self.pages.len() - 1)
    }

    /// Adds the sheets drawn on sheet `parent`. `trail` has the files from the top down to it.
    fn descend(&mut self, parent: usize, trail: &mut Vec<PathBuf>, root: usize) -> Result<()> {
        let page = self.sheets[parent].page;
        let mut order: Vec<usize> = (0..self.pages[page].sheets.len()).collect();
        order.sort_by_key(|index| {
            let sheet = &self.pages[page].sheets[*index];
            (sheet.at, sheet.uuid.clone())
        });
        for drawn in order {
            if self.sheets.len() >= MAX_SHEETS {
                bail!("the schematic has more than {MAX_SHEETS} sheets");
            }
            let folder = trail.last().and_then(|file| file.parent()).unwrap_or(Path::new("/")).to_owned();
            let sheet = &self.pages[page].sheets[drawn];
            let variables = &self.project.variables;
            let name = expand(&unescape(&sheet.file), &mut |name| variables.get(name).cloned());
            let file = plain(&folder.join(&name));
            let mut place = self.place(parent, drawn, root);
            let missing = if trail.contains(&file) {
                Some(format!("sheet '{}' shows the page it is drawn on, or one above it; it is left out", sheet.name))
            } else if !host::fs::is_file(&file) && !self.files.contains_key(&file) {
                Some(format!("sheet '{}' is empty: there is no {}", sheet.name, file.display()))
            } else {
                None
            };
            if let Some(note) = missing {
                self.notes.push(note);
                continue;
            }
            place.page = self.page(&file)?;
            self.sheets.push(place);
            trail.push(file);
            self.descend(self.sheets.len() - 1, trail, root)?;
            trail.pop();
        }
        Ok(())
    }

    fn place(&self, parent: usize, drawn: usize, root: usize) -> Sheet {
        let above = &self.sheets[parent];
        let sheet = &self.pages[above.page].sheets[drawn];
        let uuids = format!("{}/{}", above.uuids, sheet.uuid);
        let own = sheet.instances.iter().find(|instance| instance.path == above.uuids).map(|instance| instance.reference.clone());
        Sheet {
            page: 0,
            parent: Some(parent),
            drawn,
            number: own.or_else(|| self.old_number(&uuids, root)).unwrap_or_default().split_whitespace().collect(),
            uuids,
            name: String::new(),
            depth: above.depth + 1,
            attributes: Attributes {
                off_board: above.attributes.off_board || sheet.attributes.off_board,
                dnp: above.attributes.dnp || sheet.attributes.dnp,
            },
            symbols: Vec::new(),
        }
    }

    /// Before `KiCad` 7 the root page had the numbers of all pages. Paths did not begin with the root.
    fn old_number(&self, uuids: &str, root: usize) -> Option<String> {
        let (page, root) = (&self.pages[self.sheets[root].page], &self.sheets[root].uuids);
        let below = uuids.strip_prefix(root.as_str())?;
        page.numbers.iter().find(|(path, _)| path == below || path == uuids).map(|(_, number)| number.clone())
    }
}

impl Design {
    pub fn load(schematic: &Path, variant: Option<&str>) -> Result<Self> {
        if !host::fs::is_file(schematic) {
            bail!("schematic {} does not exist", schematic.display());
        }
        let file = plain(&host::fs::absolute(schematic)?);
        let project = Project::of(&file)?;
        let folder = file.parent().unwrap_or(Path::new("/")).to_owned();
        let mut tops = vec![(file.clone(), None)];
        let declared: Vec<PathBuf> = project.tops.iter().map(|top| plain(&folder.join(&top.file))).collect();
        if declared.len() > 1 && declared.contains(&file) {
            tops = declared
                .into_iter()
                .enumerate()
                .filter(|(_, file)| host::fs::is_file(file))
                .map(|(top, file)| (file, Some(top)))
                .collect();
        }
        let mut loader = Loader { project, pages: vec![], texts: vec![], files: HashMap::new(), sheets: vec![], notes: vec![] };
        for (file, top) in tops {
            loader.top(file, top)?;
        }
        let Loader { project, pages, texts, sheets, notes, .. } = loader;
        let mut aliases = project.aliases.clone();
        aliases.extend(pages.iter().flat_map(|page| page.aliases.iter().cloned()));
        if let Some(variant) = variant {
            check_variant(variant, &pages, &project)?;
        }
        let variant = variant.map(str::to_owned);
        let mut design = Self { pages, files: texts, sheets, aliases, project, file, variant, notes };
        design.number_pages();
        design.annotate();
        design.name_sheets();
        Ok(design)
    }

    /// Pages without a number get the next free one, and then all are sorted by number.
    fn number_pages(&mut self) {
        let mut used: Vec<String> = self.sheets.iter().map(|sheet| sheet.number.clone()).collect();
        let mut next = 1;
        for sheet in self.sheets.iter_mut().filter(|sheet| sheet.number.is_empty()) {
            while used.contains(&next.to_string()) {
                next += 1;
            }
            sheet.number = next.to_string();
            used.push(sheet.number.clone());
        }
        let number = |sheet: &Sheet| sheet.number.parse::<i64>().ok();
        let mut order: Vec<usize> = (0..self.sheets.len()).collect();
        order.sort_by(|a, b| {
            let (a, b) = (&self.sheets[*a], &self.sheets[*b]);
            match (number(a), number(b)) {
                (Some(a), Some(b)) => a.cmp(&b),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => compare(&a.number, &b.number, false),
            }
        });
        let mut place = vec![0; order.len()];
        for (new, old) in order.iter().enumerate() {
            place[*old] = new;
        }
        let mut sheets: Vec<Sheet> = std::mem::take(&mut self.sheets);
        for sheet in &mut sheets {
            sheet.parent = sheet.parent.map(|parent| place[parent]);
        }
        let mut sorted: Vec<(usize, Sheet)> = place.into_iter().zip(sheets).collect();
        sorted.sort_by_key(|(place, _)| *place);
        self.sheets = sorted.into_iter().map(|(_, sheet)| sheet).collect();
    }

    /// References and units, which belong to a symbol on a sheet and not to the symbol.
    fn annotate(&mut self) {
        let root = self.sheets.iter().find(|sheet| sheet.parent.is_none()).map(|sheet| (sheet.page, sheet.uuids.clone()));
        let (root_page, root_uuids) = root.unwrap_or_default();
        let old: HashMap<String, (Instance, [String; 2])> = match self.pages.get_mut(root_page) {
            Some(page) if page.version < 20221002 => {
                std::mem::take(&mut page.references).into_iter().map(|one| (format!("{root_uuids}{}", one.0.path), one)).collect()
            }
            _ => HashMap::new(),
        };
        for sheet in &mut self.sheets {
            let page = &mut self.pages[sheet.page];
            for symbol in &mut page.symbols {
                let key = format!("{}/{}", sheet.uuids, symbol.uuid.to_ascii_lowercase());
                let from_root = old.get(&key).map(|(instance, texts)| {
                    for (field, text) in ["Value", "Footprint"].iter().zip(texts).filter(|(_, text)| !text.is_empty()) {
                        symbol.fields.set(field, text);
                    }
                    (instance.reference.clone(), instance.unit)
                });
                let of = |instance: &Instance| (instance.reference.clone(), instance.unit);
                let own = || symbol.instances.iter().find(|instance| instance.path == sheet.uuids).map(of);
                // drawn for another project, or the sheet was moved
                let any = || {
                    let same = symbol.instances.iter().find(|instance| instance.project == self.project.name);
                    same.or(symbol.instances.first()).map(of)
                };
                let (mut reference, unit) = from_root.or_else(own).or_else(any).unwrap_or((String::new(), symbol.unit));
                if reference.is_empty() {
                    symbol.fields.get("Reference").clone_into(&mut reference);
                }
                if reference.is_empty() {
                    "U?".clone_into(&mut reference);
                }
                sheet.symbols.push((reference, unit));
            }
        }
    }

    fn name_sheets(&mut self) {
        let mut by_depth: Vec<usize> = (0..self.sheets.len()).collect();
        by_depth.sort_by_key(|sheet| self.sheets[*sheet].depth);
        let tops = self.sheets.iter().filter(|sheet| sheet.parent.is_none()).count();
        for index in by_depth {
            let sheet = &self.sheets[index];
            let (above, own) = match sheet.parent {
                Some(parent) => {
                    let own = &self.pages[self.sheets[parent].page].sheets[sheet.drawn].name;
                    (self.sheets[parent].name.clone(), self.shown(Scope::Sheet(index), own))
                }
                None if tops > 1 => ("/".to_owned(), self.project.tops[sheet.drawn].name.clone()),
                None => (String::new(), String::new()),
            };
            self.sheets[index].name = format!("{above}{}/", escape_net(&own));
        }
    }

    /// The sheet it is drawn on, and which box there.
    pub fn box_of(&self, sheet: usize) -> Option<(usize, usize)> {
        let sheet = &self.sheets[sheet];
        sheet.parent.map(|parent| (parent, sheet.drawn))
    }

    pub fn symbol(&self, sheet: usize, symbol: usize) -> (&Placed, Option<&Symbol>) {
        let page = &self.pages[self.sheets[sheet].page];
        let placed = &page.symbols[symbol];
        (placed, page.symbol_of(placed))
    }

    /// "U1", or "U1B" for the second unit of a part that has several.
    pub fn reference(&self, sheet: usize, symbol: usize, with_unit: bool) -> String {
        let (reference, unit) = &self.sheets[sheet].symbols[symbol];
        match self.symbol(sheet, symbol).1.filter(|library| with_unit && library.units > 1) {
            Some(library) => match library.unit_names.get(unit) {
                Some(name) => format!("{reference}{}{name}", self.project.unit_separator.map_or(String::new(), String::from)),
                None => format!("{reference}{}", self.project.unit_name(*unit)),
            },
            None => reference.clone(),
        }
    }

    fn variant_of<'a>(&self, instances: &'a [Instance], uuids: &str) -> Option<&'a Variant> {
        let name = self.variant.as_ref()?;
        let instance = instances.iter().find(|instance| instance.path == uuids)?;
        instance.variants.iter().find(|variant| variant.name == *name)
    }

    /// Of the symbol, its sheets and the areas it lies in, in the chosen variant.
    pub fn attributes(&self, sheet: usize, symbol: usize) -> Attributes {
        let place = &self.sheets[sheet];
        let (placed, library) = self.symbol(sheet, symbol);
        let own = self.variant_of(&placed.instances, &place.uuids).map_or(placed.attributes, |variant| variant.attributes);
        let mut all = vec![own, place.attributes];
        let mut below = place;
        while let Some(parent) = below.parent.map(|parent| &self.sheets[parent]) {
            let drawn = &self.pages[parent.page].sheets[below.drawn];
            all.extend(self.variant_of(&drawn.instances, &parent.uuids).map(|variant| variant.attributes));
            below = parent;
        }
        let areas = self.pages[place.page].areas.iter();
        all.extend(areas.filter(|area| area.covers(placed, library)).map(|area| area.attributes));
        Attributes { off_board: all.iter().any(|one| one.off_board), dnp: all.iter().any(|one| one.dnp) }
    }

    /// Text of a field as `KiCad` shows it.
    pub fn field(&self, sheet: usize, symbol: usize, name: &str) -> String {
        let (placed, _) = self.symbol(sheet, symbol);
        let changed = self.variant_of(&placed.instances, &self.sheets[sheet].uuids);
        let changed =
            changed.and_then(|variant| variant.fields.iter().find(|(own, _)| own == name)).map(|(_, text)| text.as_str());
        self.shown(Scope::Symbol(sheet, symbol), changed.unwrap_or_else(|| placed.fields.get(name)))
    }

    /// The value of a symbol that names a net. Before `KiCad` 8 its hidden pin did.
    pub fn power_net(&self, sheet: usize, symbol: usize) -> String {
        let root = self.sheets.iter().find(|sheet| sheet.parent.is_none()).map_or(0, |sheet| self.pages[sheet.page].version);
        let first = self.symbol(sheet, symbol).1.filter(|library| library.power == Some(Power::Global) && root < 20230221);
        let old = first.and_then(|library| library.pins.first()).filter(|pin| pin.hidden && pin.kind == "power_in");
        old.map_or_else(|| self.field(sheet, symbol, "Value"), |pin| unescape(&pin.name))
    }

    /// Without escapes, and with variables replaced.
    pub fn shown(&self, scope: Scope, text: &str) -> String {
        self.shown_at(scope, text, 0)
    }

    fn shown_at(&self, scope: Scope, text: &str, depth: u32) -> String {
        if !text.contains('{') {
            return text.to_owned();
        }
        expand(&unescape(text), &mut |name| self.variable(scope, name, depth + 1))
    }

    fn variable(&self, scope: Scope, name: &str, depth: u32) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        if let Some((place, name)) = name.split_once(':') {
            return self.of_another(place, name, depth);
        }
        match scope {
            Scope::Symbol(sheet, symbol) => {
                self.of_symbol(sheet, symbol, name, depth).or_else(|| self.variable(Scope::Sheet(sheet), name, depth))
            }
            Scope::Sheet(sheet) => self.of_sheet(sheet, name, depth),
        }
    }

    /// `${R1:Value}`, where files have the identifiers of the sheets and the symbol instead of "R1".
    fn of_another(&self, place: &str, name: &str, depth: u32) -> Option<String> {
        let (above, uuid) = place.rsplit_once('/').unwrap_or(("", place));
        let mut found = None;
        for (index, sheet) in self.sheets.iter().enumerate() {
            for (symbol, placed) in self.pages[sheet.page].symbols.iter().enumerate() {
                let by_uuid =
                    placed.uuid.eq_ignore_ascii_case(uuid) && (above.is_empty() || sheet.uuids.eq_ignore_ascii_case(above));
                if by_uuid || sheet.symbols[symbol].0 == place {
                    found = Some((index, symbol));
                }
            }
        }
        let (sheet, symbol) = found?;
        self.of_symbol(sheet, symbol, name, depth)
    }

    fn of_symbol(&self, sheet: usize, symbol: usize, name: &str, depth: u32) -> Option<String> {
        let (placed, library) = self.symbol(sheet, symbol);
        if name.eq_ignore_ascii_case("Reference") {
            return Some(self.reference(sheet, symbol, true));
        }
        if let Some((_, text)) = placed.fields.0.iter().find(|(own, _)| own.eq_ignore_ascii_case(name)) {
            return Some(self.shown_at(Scope::Symbol(sheet, symbol), text, depth));
        }
        let footprint = || self.shown_at(Scope::Symbol(sheet, symbol), placed.fields.get("Footprint"), depth);
        let (library_name, own_name) = placed.id.split_once(':').unwrap_or(("", &placed.id));
        Some(match name {
            "SIM.DEVICE" | "SIM.TYPE" | "SIM.PINS" | "SIM.PARAMS" | "SIM.LIBRARY" | "SIM.NAME" => String::new(),
            "SHORT_REFERENCE" => self.reference(sheet, symbol, false),
            "UNIT" => self.project.unit_name(self.sheets[sheet].symbols[symbol].1),
            "SYMBOL_LIBRARY" => library_name.to_owned(),
            "SYMBOL_NAME" => own_name.to_owned(),
            "SYMBOL_DESCRIPTION" => library.map_or_default(|library| library.description.clone()),
            "FOOTPRINT_LIBRARY" => footprint().split(':').next().unwrap_or_default().to_owned(),
            "FOOTPRINT_NAME" => footprint().split(':').nth(1).unwrap_or_default().to_owned(),
            _ => return None,
        })
    }

    fn of_sheet(&self, index: usize, name: &str, depth: u32) -> Option<String> {
        let sheet = &self.sheets[index];
        let page = &self.pages[sheet.page];
        let drawn = sheet.parent.map(|parent| &self.pages[self.sheets[parent].page].sheets[sheet.drawn]);
        let field = drawn.and_then(|drawn| {
            let own = |own: &str| own == name || matches!(name, "SHEETNAME" | "SHEETFILE") && own.eq_ignore_ascii_case(name);
            drawn.fields.0.iter().find(|(field, _)| own(field))
        });
        if let Some((_, text)) = field {
            return Some(self.shown_at(Scope::Sheet(index), text, depth));
        }
        let is_title = matches!(name, "TITLE" | "ISSUE_DATE" | "REVISION" | "COMPANY")
            || name.strip_prefix("COMMENT").is_some_and(|number| matches!(number.as_bytes(), [b'1'..=b'9']));
        if is_title {
            let text = page.title.get(name).map_or("", String::as_str);
            return Some(expand(text, &mut |name| self.of_project(name)));
        }
        match name {
            "#" => return Some(sheet.number.clone()),
            "##" => return Some(self.sheets.len().to_string()),
            "SHEETPATH" => return Some(sheet.name.clone()),
            _ => {}
        }
        if let Some(parent) = sheet.parent {
            return self.of_sheet(parent, name, depth);
        }
        let file = |path: Option<&std::ffi::OsStr>| path.unwrap_or_default().to_string_lossy().into_owned();
        match name {
            "SHEETNAME" => {
                Some(self.project.tops.get(sheet.drawn).map_or_else(|| "Root".to_owned(), |top: &Top| top.name.clone()))
            }
            "FILENAME" => Some(file(self.file.file_name())),
            "FILEPATH" => Some(file(Some(self.file.as_os_str()))),
            "VARIANT" | "VARIANTNAME" => Some(self.variant.clone().unwrap_or_default()),
            _ => self.of_project(name),
        }
    }

    fn of_project(&self, name: &str) -> Option<String> {
        if name == "PROJECTNAME" { Some(self.project.name.clone()) } else { self.project.variables.get(name).cloned() }
    }
}

impl Loader {
    fn top(&mut self, file: PathBuf, top: Option<usize>) -> Result<()> {
        let page = self.page(&file)?;
        let own = top.and_then(|top| self.project.tops.get(top)).map(|top| top.uuid.clone());
        let is_nil = |uuid: &String| uuid.chars().all(|c| matches!(c, '0' | '-'));
        let uuid = own.filter(|uuid| !is_nil(uuid)).unwrap_or_else(|| self.pages[page].uuid.clone());
        // the first files had no identifier for the root
        let uuid = if uuid.is_empty() { "root".to_owned() } else { uuid };
        let numbers = &self.pages[page].numbers;
        let number = numbers.iter().find(|(path, _)| path.is_empty()).map_or_default(|(_, number)| number.clone());
        self.sheets.push(Sheet {
            page,
            parent: None,
            drawn: top.unwrap_or(0),
            uuids: format!("/{uuid}"),
            name: String::new(),
            number,
            depth: 0,
            attributes: Attributes::default(),
            symbols: Vec::new(),
        });
        let root = self.sheets.len() - 1;
        self.descend(root, &mut vec![file], root)
    }
}
