//! Tab-separated table text compiled into fixed-stride records.
//!
//! The header names the columns. Every row must have the same number of cells.
//! Tabs and line endings terminate cells. Accept CRLF or LF and skip rows
//! whose first cell is `Expansion`. Match field names without regard to case,
//! ignore unknown columns and supply defaults for missing fields.

use super::link::{LinkId, LinkMisuse, NAME_LEN, pad_code};
use super::linkers::Linker;
use super::{CompileError, Ctx, ErrorKind, Note};

/// How a cell is stored in the record. Some types are not used by the shipped column layouts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum FieldType {
    /// Text of up to `size` bytes followed by a terminator, which may land in the next field.
    Ascii,
    Int,
    Short,
    Char,
    /// One byte, written only for a non-empty cell.
    Bool,
    Byte,
    Ascii2,
    UInt,
    /// Up to four bytes padded with spaces.
    Raw4,
    /// A code added to the lookup; the record keeps the four code bytes.
    Code4,
    /// A code looked up in the lookup; the record keeps the 32-bit index.
    CodeInt,
    /// A code added to the lookup; the record keeps its first byte.
    Code1,
    CodeChar,
    /// A code added to the lookup; the record keeps its first two bytes.
    Code2,
    CodeShort,
    /// A name of up to `size - 1` bytes kept in the record and added to the lookup.
    NameI,
    /// A name found in or added to the lookup; the record keeps the 16-bit index.
    NameIWord,
    NameIInt,
    /// A name looked up in the lookup; the record keeps the index.
    NameInt,
    NameShort,
    NameChar,
    /// A string key; the record keeps its 16-bit string id.
    KeyWord,
    /// The cell is handed to a linker routine.
    LinkerBit,
    LinkerUnk,
    LinkerInt,
    /// Bit `size` of the bytes at the offset is set for a non-zero number and cleared for zero.
    Bit,
}

/// What a field resolves its cell through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    None,
    StringId,
    Table(LinkId),
    Linker(Linker),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Field {
    pub(crate) name: &'static str,
    pub(crate) ty: FieldType,
    pub(crate) size: u32,
    pub(crate) offset: u32,
    pub(crate) link: Link,
}

impl Field {
    pub(crate) const fn new(name: &'static str, ty: FieldType, size: u32, offset: u32, link: Link) -> Self {
        Self { name, ty, size, offset, link }
    }

    fn table(&self) -> Option<LinkId> {
        match self.link {
            Link::Table(id) => Some(id),
            _ => None,
        }
    }
}

/// The most header columns a table may have.
const MAX_COLUMNS: usize = 0x118;
/// Room for the column map: header columns plus the fields no column names.
const MAX_MAPPED: usize = 280;
/// The longest key or linker cell; longer cells are cut.
const LONG_CELL: usize = 256;
/// Spare bytes after the last record: a text field's terminator may be written past it.
const SLACK: usize = 0x400;
const UNMAPPED: u16 = 0x7fff;
// Native sheets have a dynamically sized map. Its indices must still fit below the sentinel.
const NATIVE_LIMIT: usize = UNMAPPED as usize;

fn check_native_map(ctx: &Ctx<'_>, count: usize) -> Result<(), CompileError> {
    if count > NATIVE_LIMIT {
        return Err(ctx.error(ErrorKind::NativeMapCapacity { count, limit: NATIVE_LIMIT }, Some(1), None, None));
    }
    Ok(())
}

/// The text split into terminated cells.
pub(crate) struct Sheet {
    /// Cells end with 0; each kept line ends with 0 followed by a line feed.
    buf: Vec<u8>,
    columns: Vec<Vec<u8>>,
    /// The number of rows the compile walks.
    rows: usize,
    /// The source line of each complete kept line.
    row_lines: Vec<u32>,
    /// The cell count of each complete kept line.
    row_cells: Vec<usize>,
}

impl Sheet {
    pub(crate) fn parse(ctx: &mut Ctx<'_>, txt: &[u8]) -> Result<Self, CompileError> {
        let crlf = crlf_line_ends(txt);
        if crlf.is_some() {
            ctx.note(Note::LfLineEnds, None, None, None);
        }
        let txt = crlf.as_deref().unwrap_or(txt);
        let mut pos = 0;
        let mut header_end = None;
        while pos < txt.len() {
            let byte = txt[pos];
            pos += 1;
            if byte == b'\r' {
                if txt.get(pos) != Some(&b'\n') {
                    return Err(ctx.error(ErrorKind::BareCarriageReturn, Some(1), None, None));
                }
                header_end = Some(pos - 1);
                pos += 1;
                break;
            }
        }
        let Some(header_end) = header_end else {
            return Err(ctx.error(ErrorKind::NoHeaderEnd, Some(1), None, None));
        };
        let header = &txt[..header_end];
        if ctx.is_native() {
            check_native_map(ctx, 1 + header.iter().filter(|&&b| b == b'\t').count())?;
        }
        let columns: Vec<Vec<u8>> = header.split(|&b| b == b'\t').map(<[u8]>::to_vec).collect();
        if pos >= txt.len() {
            return Err(ctx.error(ErrorKind::NoRows, None, None, None));
        }
        if !ctx.is_native() && columns.len() > MAX_COLUMNS {
            return Err(ctx.error(ErrorKind::TooManyColumns { count: columns.len() }, Some(1), None, None));
        }

        let mut buf = Vec::with_capacity(txt.len() - pos);
        let mut count: i64 = 0;
        let mut row_lines = Vec::new();
        let mut row_cells = Vec::new();
        let mut line_no: u32 = 2;
        while pos < txt.len() {
            let mut line = Vec::new();
            let mut complete = false;
            let mut cells = 1;
            while pos < txt.len() {
                let byte = txt[pos];
                pos += 1;
                match byte {
                    b'\t' => {
                        line.push(0);
                        cells += 1;
                    }
                    b'\r' => {
                        line.push(0);
                        if txt.get(pos) != Some(&b'\n') {
                            return Err(ctx.error(ErrorKind::BareCarriageReturn, Some(line_no), None, None));
                        }
                        line.push(b'\n');
                        pos += 1;
                        complete = true;
                        break;
                    }
                    _ => line.push(byte),
                }
            }
            if complete {
                count += 1;
            }
            // The first cell is compared over ten bytes, its terminator included.
            let mut head = [0u8; 10];
            for (slot, &byte) in head.iter_mut().zip(&line) {
                *slot = byte;
            }
            if head == *b"Expansion\0" {
                count -= 1;
                ctx.note(Note::ExpansionRow, Some(line_no), None, None);
            } else {
                if complete {
                    row_lines.push(line_no);
                    row_cells.push(cells);
                } else {
                    ctx.note(Note::UnterminatedLastLine, Some(line_no), None, None);
                }
                buf.extend_from_slice(&line);
            }
            line_no += 1;
        }
        if count <= 0 {
            return Err(ctx.error(ErrorKind::NoRows, None, None, None));
        }
        Ok(Self { buf, columns, rows: count as usize, row_lines, row_cells })
    }

    pub(crate) fn rows(&self) -> usize {
        self.rows
    }

    /// Full text from a validated sheet, before any fixed-width record encoding.
    pub(super) fn column(&self, name: &str) -> impl Iterator<Item = &[u8]> {
        let column = self.columns.iter().position(|c| c.eq_ignore_ascii_case(name.as_bytes()));
        self.buf.split(|&b| b == b'\n').take(self.rows).filter_map(move |line| {
            line.split(|&b| b == 0).nth(column?)
        })
    }

    pub(super) fn line(&self, row: usize) -> Option<u32> {
        self.row_lines.get(row).copied()
    }

    fn column_name(&self, column: usize) -> String {
        String::from_utf8_lossy(&self.columns[column]).into_owned()
    }

    /// The cell at `pos` and the position after its terminator.
    fn cell(&self, pos: usize) -> Option<(&[u8], usize)> {
        let rest = self.buf.get(pos..)?;
        let len = rest.iter().position(|&b| b == 0)?;
        Some((&rest[..len], pos + len + 1))
    }
}

/// The text with every line feed that has no carriage return before it turned into CR LF, or
/// `None` when every line already ends with CR LF.
fn crlf_line_ends(txt: &[u8]) -> Option<Vec<u8>> {
    let lone = |at: usize| txt[at] == b'\n' && (at == 0 || txt[at - 1] != b'\r');
    if !(0..txt.len()).any(lone) {
        return None;
    }
    let mut out = Vec::with_capacity(txt.len() + txt.len() / 16);
    for at in 0..txt.len() {
        if lone(at) {
            out.push(b'\r');
        }
        out.push(txt[at]);
    }
    Some(out)
}

/// Map each column to the last unclaimed field with a matching name or to
/// `UNMAPPED`. Append unclaimed fields so they receive defaults.
fn map_columns(columns: &[Vec<u8>], fields: &[Field]) -> Vec<u16> {
    let mut claimed = vec![false; fields.len()];
    let mut map = Vec::with_capacity(columns.len() + fields.len());
    for column in columns {
        let found = (0..fields.len())
            .rev()
            .find(|&i| !claimed[i] && fields[i].name.as_bytes().eq_ignore_ascii_case(column));
        match found {
            Some(i) => {
                claimed[i] = true;
                map.push(i as u16);
            }
            None => map.push(UNMAPPED),
        }
    }
    map.extend((0..fields.len()).filter(|&i| !claimed[i]).map(|i| i as u16));
    map
}

/// After an optional minus sign, treat every signed byte as a digit by
/// subtracting ASCII `0`. Arithmetic wraps even for malformed input.
pub(crate) fn parse_number(cell: &[u8]) -> i32 {
    let negative = cell.first() == Some(&b'-');
    let digits = if negative { &cell[1..] } else { cell };
    let mut value: i32 = 0;
    for &byte in digits {
        value = value.wrapping_mul(10).wrapping_add(byte as i8 as i32).wrapping_sub(b'0' as i32);
    }
    if negative { value.wrapping_neg() } else { value }
}

/// A cell's value when it is an optional minus sign and decimal digits only; such a cell is
/// checked against its field's range. More than 18 digits count as out of every range.
pub(crate) fn exact_number(cell: &[u8]) -> Option<i64> {
    let negative = cell.first() == Some(&b'-');
    let digits = if negative { &cell[1..] } else { cell };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if digits.len() > 18 {
        return Some(if negative { i64::MIN } else { i64::MAX });
    }
    let value = digits.iter().fold(0_i64, |value, &digit| value * 10 + i64::from(digit - b'0'));
    Some(if negative { -value } else { value })
}

/// Whether `value` fits a field of `bytes` bytes read as signed or as unsigned; -1 is the
/// "none" value of every index field.
pub(crate) fn fits(value: i64, bytes: u8) -> bool {
    let bits = u32::from(bytes) * 8;
    value >= -(1_i64 << (bits - 1)) && value < (1_i64 << bits)
}

/// Bounds-checked writes into the record buffer; bytes past it are dropped.
pub(crate) fn put(buf: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(dst) = buf.get_mut(at..at + bytes.len()) {
        dst.copy_from_slice(bytes);
    }
}

fn link_error(ctx: &mut Ctx<'_>, id: LinkId, misuse: LinkMisuse, line: Option<u32>, column: String) -> CompileError {
    ctx.error(ErrorKind::LinkMisuse { link: id, misuse: format!("{misuse:?}") }, line, Some(column), None)
}

/// Compiles `sheet` into `rows * stride` record bytes.
pub(crate) fn compile_sheet(
    ctx: &mut Ctx<'_>,
    sheet: &Sheet,
    fields: &[Field],
    stride: usize,
) -> Result<Vec<u8>, CompileError> {
    compile_fields(ctx, sheet, fields, stride, Some(&[]))
}

/// When the native layout has two records per row, report columns ignored by both
/// layouts only once, while compiling the main record.
pub(super) fn compile_fields(
    ctx: &mut Ctx<'_>,
    sheet: &Sheet,
    fields: &[Field],
    stride: usize,
    extension: Option<&[Field]>,
) -> Result<Vec<u8>, CompileError> {
    if ctx.is_native() {
        check_native_map(ctx, fields.len())?;
    }
    let map = map_columns(&sheet.columns, fields);
    if ctx.is_native() {
        check_native_map(ctx, map.len())?;
    } else if map.len() > MAX_MAPPED {
        return Err(ctx.error(ErrorKind::TooManyFields { count: map.len() }, Some(1), None, None));
    }
    let columns = sheet.columns.len();
    for (column, &field) in map.iter().take(columns).enumerate() {
        if field == UNMAPPED
            && let Some(extra) = extension
            && !extra.iter().any(|f| f.name.as_bytes().eq_ignore_ascii_case(&sheet.columns[column]))
        {
            ctx.note(Note::IgnoredColumn, Some(1), Some(sheet.column_name(column)), None);
        }
    }
    for &field in &map[columns..] {
        ctx.note(Note::DefaultedField { field: fields[field as usize].name }, None, None, None);
    }

    let rows = sheet.rows;
    let capacity_error = || ctx.error(ErrorKind::TableCapacity { rows, stride }, None, None, None);
    let len = rows.checked_mul(stride).and_then(|len| len.checked_add(SLACK)).ok_or_else(capacity_error)?;
    let mut records = Vec::new();
    records.try_reserve_exact(len).map_err(|_| capacity_error())?;
    records.resize(len, 0u8);
    let has_link_fields = map.iter().take(columns).any(|&f| {
        f != UNMAPPED
            && matches!(
                fields[f as usize].ty,
                FieldType::Code4
                    | FieldType::Code1
                    | FieldType::Code2
                    | FieldType::NameI
                    | FieldType::NameIWord
                    | FieldType::NameIInt
            )
    });

    if has_link_fields {
        let mut pos = 0;
        for row in 0..rows {
            let base = row * stride;
            let line = sheet.line(row);
            for (column, &f) in map.iter().take(columns).enumerate() {
                let Some((cell, next)) = sheet.cell(pos) else {
                    return Err(ctx.error(ErrorKind::RowPastEnd, line, Some(sheet.column_name(column)), None));
                };
                pos = next;
                if f == UNMAPPED {
                    continue;
                }
                let field = &fields[f as usize];
                let at = base + field.offset as usize;
                match field.ty {
                    FieldType::Code4 | FieldType::Code1 | FieldType::Code2 => {
                        let code = pad_code(cell);
                        let id = field.table().expect("code fields name their lookup");
                        let Some(link) = ctx.links.get_mut(id) else {
                            return Err(missing_lookup(ctx, id, line, sheet.column_name(column)));
                        };
                        let duplicate = link.find_code(code).map(|i| i >= 0).unwrap_or(false);
                        let index = match link.add_code(code) {
                            Ok(index) => index,
                            Err(misuse) => return Err(link_error(ctx, id, misuse, line, sheet.column_name(column))),
                        };
                        let bytes = code.to_le_bytes();
                        match field.ty {
                            FieldType::Code4 => put(&mut records, at, &bytes),
                            FieldType::Code1 => {
                                if index > 0xff {
                                    return Err(ctx.error(
                                        ErrorKind::CodeIndexTooLarge { link: id, index },
                                        line,
                                        Some(sheet.column_name(column)),
                                        Some(cell),
                                    ));
                                }
                                put(&mut records, at, &bytes[..1]);
                            }
                            _ => {
                                if index > 0xffff {
                                    return Err(ctx.error(
                                        ErrorKind::CodeIndexTooLarge { link: id, index },
                                        line,
                                        Some(sheet.column_name(column)),
                                        Some(cell),
                                    ));
                                }
                                put(&mut records, at, &bytes[..2]);
                            }
                        }
                        if duplicate {
                            ctx.note(Note::DuplicateCode { link: id }, line, Some(sheet.column_name(column)), Some(cell));
                        }
                    }
                    FieldType::NameI => {
                        let keep = (field.size as usize).saturating_sub(1).min(cell.len());
                        put(&mut records, at, &cell[..keep]);
                        put(&mut records, at + keep, &[0]);
                        let id = field.table().expect("name fields name their lookup");
                        let Some(link) = ctx.links.get_mut(id) else {
                            return Err(missing_lookup(ctx, id, line, sheet.column_name(column)));
                        };
                        let duplicate = link.find_name(&cell[..keep]).map(|i| i >= 0).unwrap_or(false);
                        if let Err(misuse) = link.add_name(&cell[..keep]) {
                            return Err(link_error(ctx, id, misuse, line, sheet.column_name(column)));
                        }
                        if duplicate {
                            ctx.note(Note::DuplicateName { link: id }, line, Some(sheet.column_name(column)), Some(cell));
                        }
                    }
                    FieldType::NameIWord | FieldType::NameIInt => {
                        let native = ctx.is_native();
                        let name = if native { cell } else { &cell[..cell.len().min(NAME_LEN)] };
                        let id = field.table().expect("name fields name their lookup");
                        let Some(link) = ctx.links.get_mut(id) else {
                            return Err(missing_lookup(ctx, id, line, sheet.column_name(column)));
                        };
                        // Frames of one sequence share an id. Indexed native tables instead
                        // advance for every row, including blank keys and duplicate names.
                        let result = if native && id != LinkId::MonSeq {
                            link.add_name(name)
                        } else {
                            link.find_or_add_name(name)
                        };
                        let index = match result {
                            Ok(index) => index,
                            Err(misuse) => return Err(link_error(ctx, id, misuse, line, sheet.column_name(column))),
                        };
                        if field.ty == FieldType::NameIWord {
                            if !fits(i64::from(index), 2) {
                                out_of_range(ctx, 2, line, sheet.column_name(column), cell)?;
                            }
                            put(&mut records, at, &(index as u16).to_le_bytes());
                        } else {
                            put(&mut records, at, &index.to_le_bytes());
                        }
                    }
                    _ => {}
                }
            }
            if sheet.buf.get(pos) != Some(&b'\n') {
                return Err(row_shape(ctx, sheet, row));
            }
            pos += 1;
        }
    }

    let mut pos = 0;
    for row in 0..rows {
        let base = row * stride;
        let line = sheet.line(row);
        for (column, &f) in map.iter().take(columns).enumerate() {
            let Some((cell, next)) = sheet.cell(pos) else {
                return Err(ctx.error(ErrorKind::RowPastEnd, line, Some(sheet.column_name(column)), None));
            };
            pos = next;
            if f == UNMAPPED {
                continue;
            }
            let field = &fields[f as usize];
            let at = base + field.offset as usize;
            match field.ty {
                FieldType::Ascii | FieldType::Ascii2 => {
                    let keep = cell.len().min(field.size as usize);
                    put(&mut records, at, &cell[..keep]);
                    put(&mut records, at + keep, &[0]);
                }
                FieldType::Raw4 => put(&mut records, at, &pad_code(cell).to_le_bytes()),
                FieldType::Code4
                | FieldType::Code1
                | FieldType::Code2
                | FieldType::NameI
                | FieldType::NameIWord
                | FieldType::NameIInt => {}
                FieldType::CodeInt | FieldType::CodeChar | FieldType::CodeShort => {
                    let id = field.table().expect("code fields name their lookup");
                    let index = match ctx.links.get(id) {
                        Some(link) => match link.find_code(pad_code(cell)) {
                            Ok(index) => index,
                            Err(misuse) => return Err(link_error(ctx, id, misuse, line, sheet.column_name(column))),
                        },
                        None => return Err(missing_lookup(ctx, id, line, sheet.column_name(column))),
                    };
                    if index < 0 && !cell.is_empty() {
                        ctx.note(Note::UnresolvedLookup { link: id }, line, Some(sheet.column_name(column)), Some(cell));
                    }
                    let bytes = match field.ty {
                        FieldType::CodeChar => 1,
                        FieldType::CodeShort => 2,
                        _ => 4,
                    };
                    if !fits(i64::from(index), bytes) {
                        out_of_range(ctx, bytes, line, sheet.column_name(column), cell)?;
                    }
                    match field.ty {
                        FieldType::CodeInt => put(&mut records, at, &index.to_le_bytes()),
                        FieldType::CodeChar => put(&mut records, at, &[index as u8]),
                        _ => put(&mut records, at, &(index as u16).to_le_bytes()),
                    }
                }
                FieldType::NameInt | FieldType::NameShort | FieldType::NameChar => {
                    let name = if ctx.is_native() { cell } else { &cell[..cell.len().min(NAME_LEN)] };
                    let id = field.table().expect("name fields name their lookup");
                    let index = match ctx.links.get(id) {
                        Some(link) => match link.find_name(name) {
                            Ok(index) => index,
                            Err(misuse) => return Err(link_error(ctx, id, misuse, line, sheet.column_name(column))),
                        },
                        None => return Err(missing_lookup(ctx, id, line, sheet.column_name(column))),
                    };
                    if index < 0 && !cell.is_empty() {
                        ctx.note(Note::UnresolvedLookup { link: id }, line, Some(sheet.column_name(column)), Some(cell));
                    }
                    let bytes = match field.ty {
                        FieldType::NameChar => 1,
                        FieldType::NameShort => 2,
                        _ => 4,
                    };
                    if !fits(i64::from(index), bytes) {
                        out_of_range(ctx, bytes, line, sheet.column_name(column), cell)?;
                    }
                    match field.ty {
                        FieldType::NameInt => put(&mut records, at, &index.to_le_bytes()),
                        FieldType::NameShort => put(&mut records, at, &(index as u16).to_le_bytes()),
                        _ => put(&mut records, at, &[index as u8]),
                    }
                }
                FieldType::Int
                | FieldType::Short
                | FieldType::Char
                | FieldType::Bool
                | FieldType::Byte
                | FieldType::UInt
                | FieldType::Bit => {
                    let digits = if ctx.is_native() { cell.trim_ascii() } else { cell };
                    let exact = exact_number(digits);
                    let value = if ctx.is_native() {
                        match exact {
                            Some(value) => value as i32,
                            None if digits.is_empty() => 0,
                            None => {
                                ctx.note(Note::InvalidNumber, line, Some(sheet.column_name(column)), Some(cell));
                                0
                            }
                        }
                    } else {
                        parse_number(cell)
                    };
                    let bytes = match field.ty {
                        FieldType::Int | FieldType::UInt => 4,
                        FieldType::Short => 2,
                        FieldType::Char | FieldType::Byte | FieldType::Bool => 1,
                        _ => 0,
                    };
                    if bytes > 0 && exact.is_some_and(|exact| !fits(exact, bytes)) {
                        out_of_range(ctx, bytes, line, sheet.column_name(column), cell)?;
                    }
                    match field.ty {
                        FieldType::Int | FieldType::UInt => put(&mut records, at, &value.to_le_bytes()),
                        FieldType::Short => put(&mut records, at, &(value as u16).to_le_bytes()),
                        FieldType::Char | FieldType::Byte => put(&mut records, at, &[value as u8]),
                        FieldType::Bool => {
                            if !cell.is_empty() {
                                put(&mut records, at, &[value as u8]);
                            }
                        }
                        _ => {
                            let byte = at + (field.size as usize >> 3);
                            let mask = 1u8 << (field.size & 7);
                            if let Some(slot) = records.get_mut(byte) {
                                if value != 0 {
                                    *slot |= mask;
                                } else {
                                    *slot &= !mask;
                                }
                            }
                        }
                    }
                }
                FieldType::KeyWord => {
                    if field.link == Link::StringId {
                        let key = if ctx.is_native() { cell } else { &cell[..cell.len().min(LONG_CELL)] };
                        let id = match (ctx.strings)(key) {
                            0 if !ctx.is_native() => 0x1506,
                            id => id,
                        };
                        put(&mut records, at, &id.to_le_bytes());
                    }
                }
                FieldType::LinkerBit | FieldType::LinkerUnk | FieldType::LinkerInt => {
                    if let Link::Linker(linker) = field.link {
                        let text = if ctx.is_native() { cell } else { &cell[..cell.len().min(LONG_CELL)] };
                        let at_line = super::CellAt { line, column: Some(sheet.column_name(column)) };
                        linker.call(ctx, Some(text), &mut records[base..], field.offset, field.size, &at_line)?;
                    }
                }
            }
        }
        for &f in &map[columns..] {
            let field = &fields[f as usize];
            let at = base + field.offset as usize;
            match field.ty {
                FieldType::Ascii
                | FieldType::Char
                | FieldType::Bool
                | FieldType::Byte
                | FieldType::Ascii2
                | FieldType::Code1
                | FieldType::NameI => put(&mut records, at, &[0]),
                FieldType::Short | FieldType::Code2 | FieldType::NameIWord | FieldType::KeyWord => {
                    put(&mut records, at, &[0, 0])
                }
                FieldType::Int | FieldType::UInt | FieldType::Raw4 | FieldType::Code4 | FieldType::NameIInt => {
                    put(&mut records, at, &[0; 4])
                }
                FieldType::CodeInt | FieldType::NameInt => put(&mut records, at, &[0xff; 4]),
                FieldType::CodeChar | FieldType::NameChar => put(&mut records, at, &[0xff]),
                FieldType::CodeShort | FieldType::NameShort => put(&mut records, at, &[0xff; 2]),
                FieldType::LinkerBit | FieldType::LinkerUnk | FieldType::LinkerInt => {
                    if let Link::Linker(linker) = field.link {
                        let at_line = super::CellAt { line, column: None };
                        linker.call(ctx, None, &mut records[base..], field.offset, field.size, &at_line)?;
                    }
                }
                FieldType::Bit => {}
            }
        }
        if sheet.buf.get(pos) != Some(&b'\n') {
            return Err(row_shape(ctx, sheet, row));
        }
        pos += 1;
    }
    records.truncate(rows * stride);
    Ok(records)
}

fn out_of_range(ctx: &mut Ctx<'_>, bytes: u8, line: Option<u32>, column: String, cell: &[u8]) -> Result<(), CompileError> {
    if ctx.is_native() {
        return Err(ctx.error(ErrorKind::ValueOutOfRange { bytes }, line, Some(column), Some(cell)));
    }
    ctx.note(Note::ValueOutOfRange { bytes }, line, Some(column), Some(cell));
    Ok(())
}

fn missing_lookup(ctx: &mut Ctx<'_>, id: LinkId, line: Option<u32>, column: String) -> CompileError {
    ctx.error(ErrorKind::MissingLookup { link: id }, line, Some(column), None)
}

fn row_shape(ctx: &mut Ctx<'_>, sheet: &Sheet, row: usize) -> CompileError {
    let found = sheet.row_cells.get(row).copied().unwrap_or(0);
    let kind = ErrorKind::RowShape { expected: sheet.columns.len(), found };
    ctx.error(kind, sheet.line(row), None, None)
}
