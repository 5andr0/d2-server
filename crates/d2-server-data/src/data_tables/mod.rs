//! Compiles the game's tab-separated data tables into the record files the server loads.
//!
//! [`compile_all`] reads every table in load order through a caller-supplied source, so the
//! text may come from archives, a loose directory or an override directory. Each output is the
//! record count as a little-endian `u32` followed by the fixed-stride records; formula bytecode
//! files are written raw. Later tables resolve codes and names through lookups that earlier
//! tables fill, so the order is fixed.
//!
//! [`compile_native`] uses the top-level D2R text tables, including their own row indices,
//! string ids and additional columns. The records are internal to the server.
//!
//! Text is read as the game reads it. Columns are matched by name without regard to case;
//! unknown columns are skipped and missing columns take a default, and both are reported. A line
//! whose first cell is `Expansion` is dropped. Lines end with CR LF; a line feed alone is read
//! as CR LF and reported. Every row must hold as many cells as the header; anything else, such as
//! a carriage return alone, stops the compile with an error that names the file, line, column and
//! cell.

mod calc;
mod excel;
mod fields;
mod link;
mod linkers;
mod native_fields;
#[cfg(test)]
mod native_tests;
mod tables;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fmt;

use link::Links;

pub use link::LinkId;

pub use tables::{TABLES, columns_at, compile_all, compile_native, source_files};
pub(crate) use tables::compile_legacy_overrides;

/// Compile the native demon sacrifice formulas. Their source is the caster, with
/// parameters for difficulty, Consume rank and hard points in Death Mark.
pub fn compile_consume_calc(cell: &str) -> Vec<u8> {
    let text = cell.to_ascii_lowercase()
        .replace("sksrc (", "sksrc(")
        .replace("sksrc('consume'.lvl)", "rank")
        .replace("sksrc('death mark'.blvl)", "mark");
    if text.contains("sksrc") {
        return Vec::new();
    }
    let mut links = Links::native();
    links.create(LinkId::SkillCalc);
    let params = links.get_mut(LinkId::SkillCalc).unwrap();
    for code in [b"diff", b"rank", b"mark"] {
        params.add_code(link::pad_code(code)).unwrap();
    }
    calc::compile(text.as_bytes(), calc::CalcKind::Skills, &links)
}

/// Compile the Bind Demon subset of MonPet *text* to the server's skill VM.
/// The monster VM has different opcodes. Its channel remainder takes a literal
/// divisor, so lower it to integer arithmetic before using the skill compiler.
pub fn compile_bind_calc(cell: &str) -> Vec<u8> {
    let mut text = cell.to_ascii_lowercase()
        .replace("sksrc('bind demon'.sctk)", "tick")
        .replace("sksrc('bind demon'.blvl)", "hard")
        .replace("sksrc('bind demon'.dm34)", "dm34")
        .replace("sksrc('death mark'.blvl)", "mark")
        .replace("stat('maxhp'.accr)", "mxhp")
        .replace("stat('monster_playercount'.accr)", "plrs")
        .replace(' ', "");
    if let Some((before, after)) = text.split_once("tick%") {
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let (divisor, tail) = after.split_at(digits);
        let Ok(n @ 1..) = divisor.parse::<i32>() else { return Vec::new() };
        text = format!("{before}(tick-(tick/{n})*{n}){tail}");
    }
    let names = ["hpct", "elte", "hard", "dm34", "mark", "tick", "mxhp", "plrs", "pcl1", "pcl2", "pcl3", "pcl4", "pcl5"];
    if text.contains('%') || text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|s| s.starts_with(|c: char| c.is_ascii_alphabetic()) && !matches!(s, "min" | "max") && !names.contains(&s))
    {
        return Vec::new();
    }
    let mut links = Links::native();
    links.create(LinkId::SkillCalc);
    let params = links.get_mut(LinkId::SkillCalc).unwrap();
    for name in names {
        params.add_code(link::pad_code(name.as_bytes())).unwrap();
    }
    calc::compile(text.as_bytes(), calc::CalcKind::Skills, &links)
}

/// Where in a table a note or error applies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    /// The text file, such as `weapons.txt`.
    pub file: String,
    /// The 1-based source line; the header is line 1.
    pub line: Option<u32>,
    /// The header name of the column.
    pub column: Option<String>,
    /// The cell text.
    pub value: Option<String>,
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.file)?;
        if let Some(line) = self.line {
            write!(f, " line {line}")?;
        }
        if let Some(column) = &self.column {
            write!(f, " column {column:?}")?;
        }
        if let Some(value) = &self.value {
            write!(f, " value {value:?}")?;
        }
        Ok(())
    }
}

/// Why a table did not compile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// The source has no such table.
    MissingFile,
    /// The header line does not end with CR LF.
    NoHeaderEnd,
    /// A carriage return is not followed by a line feed.
    BareCarriageReturn,
    /// The table has no complete data row.
    NoRows,
    TooManyColumns { count: usize },
    /// The legacy loader cannot accept this many records in the table.
    TooManyRows { count: usize, limit: usize },
    /// Header columns plus unnamed fields exceed the column map.
    TooManyFields { count: usize },
    /// The native column map must leave an index available for unmatched columns.
    NativeMapCapacity { count: usize, limit: usize },
    /// The row count or record buffer does not fit the server table format.
    TableCapacity { rows: usize, stride: usize },
    /// A native value would be lost if written to this field.
    ValueOutOfRange { bytes: u8 },
    /// A row holds a different number of cells than the header.
    RowShape { expected: usize, found: usize },
    /// The cells ran out before the row did.
    RowPastEnd,
    /// A lookup the column needs does not exist at this point of the load order.
    MissingLookup { link: LinkId },
    /// Codes and names were mixed in one lookup.
    LinkMisuse { link: LinkId, misuse: String },
    /// A one- or two-byte code column was given more codes than it can index.
    CodeIndexTooLarge { link: LinkId, index: i32 },
    /// A recipe modifier that takes a value ends the cell.
    RecipeValueMissing,
    /// A table that replaces this one is present, which the loader refuses.
    ConflictingFile { file: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileError {
    pub kind: ErrorKind,
    pub at: Location,
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.at)?;
        match &self.kind {
            ErrorKind::MissingFile => f.write_str("file not found"),
            ErrorKind::NoHeaderEnd => f.write_str("the header line does not end with CR LF"),
            ErrorKind::BareCarriageReturn => f.write_str("carriage return without line feed"),
            ErrorKind::NoRows => f.write_str("no complete data row"),
            ErrorKind::TooManyColumns { count } => write!(f, "{count} columns, at most 280 allowed"),
            ErrorKind::TooManyRows { count, limit } => write!(f, "{count} rows, at most {limit} allowed"),
            ErrorKind::TooManyFields { count } => write!(f, "{count} columns and unnamed fields, at most 280 allowed"),
            ErrorKind::NativeMapCapacity { count, limit } => {
                write!(f, "{count} entries in native column map, at most {limit} allowed")
            }
            ErrorKind::TableCapacity { rows, stride } => write!(f, "cannot store {rows} records of {stride} bytes"),
            ErrorKind::ValueOutOfRange { bytes } => write!(f, "value exceeds a {bytes}-byte native field"),
            ErrorKind::RowShape { expected, found } => {
                write!(f, "the row has {found} cells, the header has {expected}")
            }
            ErrorKind::RowPastEnd => f.write_str("the row ends early"),
            ErrorKind::MissingLookup { link } => write!(f, "lookup {link:?} does not exist yet"),
            ErrorKind::LinkMisuse { link, misuse } => write!(f, "lookup {link:?}: {misuse}"),
            ErrorKind::CodeIndexTooLarge { link, index } => write!(f, "lookup {link:?}: index {index} too large"),
            ErrorKind::RecipeValueMissing => f.write_str("a recipe modifier has no value"),
            ErrorKind::ConflictingFile { file } => write!(f, "{file} is present and is not accepted"),
        }
    }
}

impl std::error::Error for CompileError {}

/// Something the compile accepted but that may not be what the author meant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// No field reads this column.
    IgnoredColumn,
    /// No column names this field, so it takes its default.
    DefaultedField { field: &'static str },
    /// A line starting with `Expansion` was dropped.
    ExpansionRow,
    /// The last line has no line end and is not compiled.
    UnterminatedLastLine,
    /// Lines end with LF alone; they are read as CR LF.
    LfLineEnds,
    /// A non-empty cell names nothing in its lookup.
    UnresolvedLookup { link: LinkId },
    /// A linker cell names nothing it can resolve.
    UnresolvedName,
    /// A code already present was bumped to the next free code.
    DuplicateCode { link: LinkId },
    /// A name already present took a new index.
    DuplicateName { link: LinkId },
    /// A formula does not compile; -1 is stored.
    FormulaNotCompiled,
    /// A nonempty native numeric cell is not decimal. The record keeps zero.
    InvalidNumber,
    /// A set item recipe output ignores its modifiers.
    SetOutputModifiersIgnored,
    /// A value outside the range of its `bytes`-wide field; only its low bytes are stored.
    ValueOutOfRange { bytes: u8 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub note: Note,
    pub at: Location,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {:?}", self.at, self.note)
    }
}

/// The result of [`compile_all`].
#[derive(Debug, Default)]
pub struct CompiledTables {
    /// Output files by name, such as `weapons.bin` or `skillscode.bin`. A later compile of the
    /// same name replaces an earlier one.
    pub bins: BTreeMap<String, Vec<u8>>,
    pub notes: Vec<Diagnostic>,
    /// The error that stopped the compile; the outputs are then incomplete and must not be used.
    pub error: Option<CompileError>,
}

/// Formula bytecode collected while compiling.
#[derive(Debug, Default)]
pub(crate) struct CodeBuffers {
    pub(crate) skills: Vec<u8>,
    pub(crate) skill_desc: Vec<u8>,
    pub(crate) missiles: Vec<u8>,
    pub(crate) items: Vec<u8>,
}

/// The cell a linker works on, for its notes.
pub(crate) struct CellAt {
    pub(crate) line: Option<u32>,
    pub(crate) column: Option<String>,
}

/// State shared by every table of one compile.
pub(crate) struct Ctx<'a> {
    native: bool,
    legacy_limits: bool,
    /// The text file being compiled.
    pub(crate) file: String,
    pub(crate) links: Links,
    pub(crate) strings: &'a dyn Fn(&[u8]) -> u16,
    pub(crate) code: CodeBuffers,
    /// The compiled outputs so far, by file name without extension.
    pub(crate) bins: BTreeMap<String, Vec<u8>>,
    pub(crate) notes: Vec<Diagnostic>,
}

impl<'a> Ctx<'a> {
    pub(crate) fn new(strings: &'a dyn Fn(&[u8]) -> u16) -> Self {
        Self {
            native: false,
            legacy_limits: false,
            file: String::new(),
            links: Links::default(),
            strings,
            code: CodeBuffers::default(),
            bins: BTreeMap::new(),
            notes: Vec::new(),
        }
    }

    pub(crate) fn native(strings: &'a dyn Fn(&[u8]) -> u16) -> Self {
        Self { native: true, links: Links::native(), ..Self::new(strings) }
    }

    pub(crate) fn is_native(&self) -> bool {
        self.native
    }

    fn location(&self, line: Option<u32>, column: Option<String>, value: Option<&[u8]>) -> Location {
        Location {
            file: self.file.clone(),
            line,
            column,
            value: value.map(|v| String::from_utf8_lossy(v).into_owned()),
        }
    }

    pub(crate) fn note(&mut self, note: Note, line: Option<u32>, column: Option<String>, value: Option<&[u8]>) {
        let at = self.location(line, column, value);
        self.notes.push(Diagnostic { note, at });
    }

    pub(crate) fn error(
        &self,
        kind: ErrorKind,
        line: Option<u32>,
        column: Option<String>,
        value: Option<&[u8]>,
    ) -> CompileError {
        CompileError { kind, at: self.location(line, column, value) }
    }
}
