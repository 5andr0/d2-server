//! Cells that need more than a plain lookup: formulas, cube recipe items, monster skill modes,
//! animation components and preset placements.

use super::calc::{self, CalcKind};
use super::excel::put;
use super::link::{LinkId, pad_code};
use super::{CellAt, CompileError, Ctx, ErrorKind, Note};

/// The routine a linker column calls. `offset` is the field's offset value, which some linkers
/// read as an index instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Linker {
    /// A skill formula appended to the skill bytecode.
    SkillCode,
    /// A skill description formula appended to the description bytecode.
    SkillDescCode,
    /// A missile formula appended to the missile bytecode.
    MissileCalc,
    /// An item property formula appended to the item bytecode.
    ItemCode,
    /// A number, or a skill, monster type or state name.
    SkillMonTypeOrState,
    /// The mode a monster uses for skill slot `offset`.
    MonStatsSkill,
    /// The variants of animation component `offset`.
    MonStats2Components,
    /// A superunique, monster or placement name.
    MonPresetPlace,
    /// Cube recipe input `offset`.
    CubeInput,
    /// Cube recipe output `offset`.
    CubeOutput,
    /// A number or stat name stored at the record start.
    CubeStat,
}

/// Skip leading whitespace and parse an optional sign followed by decimal digits.
/// Stop at the first other byte and clamp the result to the `i32` range.
pub(crate) fn atoi(text: &[u8]) -> i32 {
    let mut at = 0;
    while at < text.len() && matches!(text[at], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        at += 1;
    }
    let negative = text.get(at) == Some(&b'-');
    if matches!(text.get(at), Some(b'-' | b'+')) {
        at += 1;
    }
    let mut value: i64 = 0;
    while let Some(&digit) = text.get(at).filter(|b| b.is_ascii_digit()) {
        value = (value * 10 + (digit - b'0') as i64).min(i64::from(i32::MAX) + 1);
        at += 1;
    }
    let value = if negative { -value } else { value };
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

fn get_u16(rec: &[u8], at: usize) -> i16 {
    rec.get(at..at + 2).map_or(0, |b| i16::from_le_bytes([b[0], b[1]]))
}

/// Split a recipe cell at the first matching separator on each call.
/// The caller can change the separator set between fields.
struct Pieces<'a> {
    rest: Option<&'a [u8]>,
}

impl<'a> Pieces<'a> {
    fn next(&mut self, separators: &[u8]) -> Option<&'a [u8]> {
        let rest = self.rest?;
        match rest.iter().position(|b| separators.contains(b)) {
            Some(at) => {
                self.rest = Some(&rest[at + 1..]);
                Some(&rest[..at])
            }
            None => {
                self.rest = None;
                Some(rest)
            }
        }
    }
}

/// Drops one leading quote and cuts the text at the next quote.
fn unquote(text: &[u8]) -> &[u8] {
    let text = text.strip_prefix(b"\"").unwrap_or(text);
    let end = text.iter().position(|&b| b == b'"').unwrap_or(text.len());
    &text[..end]
}

const QUALITIES: [&[u8]; 9] = [b"low", b"nor", b"hiq", b"mag", b"set", b"rar", b"uni", b"crf", b"tmp"];

impl Linker {
    pub(crate) fn call(
        self,
        ctx: &mut Ctx<'_>,
        text: Option<&[u8]>,
        rec: &mut [u8],
        offset: u32,
        _size: u32,
        at: &CellAt,
    ) -> Result<(), CompileError> {
        let offset = offset as usize;
        match self {
            Self::SkillCode | Self::SkillDescCode | Self::MissileCalc | Self::ItemCode => {
                let Some(text) = text else {
                    put(rec, offset, &(-1i32).to_le_bytes());
                    return Ok(());
                };
                let kind = match self {
                    Self::MissileCalc => CalcKind::Missiles,
                    Self::ItemCode => CalcKind::Items,
                    _ => CalcKind::Skills,
                };
                let code = calc::compile(text, kind, &ctx.links);
                if code.is_empty() {
                    if !text.is_empty() {
                        ctx.note(Note::FormulaNotCompiled, at.line, at.column.clone(), Some(text));
                    }
                    put(rec, offset, &(-1i32).to_le_bytes());
                    return Ok(());
                }
                let buffer = match self {
                    Self::SkillCode => &mut ctx.code.skills,
                    Self::SkillDescCode => &mut ctx.code.skill_desc,
                    Self::MissileCalc => &mut ctx.code.missiles,
                    _ => &mut ctx.code.items,
                };
                let start = buffer.len() as u32;
                buffer.extend_from_slice(&code);
                put(rec, offset, &start.to_le_bytes());
            }
            Self::SkillMonTypeOrState => {
                let value = match text {
                    Some(text) if !text.is_empty() => {
                        if text[0] == b'-' || text[0].is_ascii_digit() {
                            atoi(text)
                        } else {
                            let found = [LinkId::Skills, LinkId::MonType, LinkId::States]
                                .into_iter()
                                .map(|id| ctx.links.name_index(id, text))
                                .find(|&index| index >= 0);
                            if found.is_none() {
                                ctx.note(Note::UnresolvedName, at.line, at.column.clone(), Some(text));
                            }
                            found.unwrap_or(0)
                        }
                    }
                    _ => 0,
                };
                put(rec, offset, &value.to_le_bytes());
            }
            Self::MonStatsSkill => {
                let slot = offset;
                if slot > 7 {
                    return Ok(());
                }
                put(rec, 0x180 + slot, &[0]);
                let skill = get_u16(rec, 0x170 + slot * 2);
                put(rec, 0x188 + slot * 2, &(-1i16).to_le_bytes());
                let Some(text) = text else { return Ok(()) };
                if skill < 0 {
                    return Ok(());
                }
                if text.len() <= 3 {
                    let mode = ctx.links.code_index(LinkId::MonMode, pad_code(text)) as i8;
                    put(rec, 0x180 + slot, &[mode as u8]);
                    if mode >= 0 && mode != 14 {
                        return Ok(());
                    }
                }
                put(rec, 0x180 + slot, &[14]);
                let sequence = ctx.links.name_index(LinkId::MonSeq, text);
                if sequence < 0 {
                    ctx.note(Note::UnresolvedName, at.line, at.column.clone(), Some(text));
                }
                put(rec, 0x188 + slot * 2, &(sequence as i16).to_le_bytes());
            }
            Self::MonStats2Components => {
                let component = offset;
                if component > 15 {
                    return Ok(());
                }
                put(rec, 0x15 + component, &[0]);
                put(rec, 0x26 + component * 12, &[0xff; 12]);
                let Some(text) = text else { return Ok(()) };
                let mut pieces = Pieces { rest: Some(unquote(text)) };
                let mut count = 0;
                while let Some(piece) = pieces.next(b",") {
                    if piece.is_empty() || piece.len() > 4 {
                        break;
                    }
                    let code = ctx.links.code_index(LinkId::CompCode, pad_code(piece));
                    if code < 0 {
                        ctx.note(Note::UnresolvedName, at.line, at.column.clone(), Some(piece));
                    }
                    put(rec, 0x26 + component * 12 + count, &[code as u8]);
                    count += 1;
                    if pieces.rest.is_none() || count >= 12 {
                        break;
                    }
                }
                put(rec, 0x15 + component, &[count as u8]);
                if component == 15 {
                    let total: u32 = (0..16).map(|i| rec[0x15 + i] as u32).filter(|&n| n > 1).map(|n| n - 1).sum();
                    put(rec, 0x25, &[total.min(254) as u8]);
                }
            }
            Self::MonPresetPlace => {
                put(rec, 1, &[0]);
                put(rec, 2, &[0, 0]);
                let Some(text) = text.filter(|t| !t.is_empty()) else { return Ok(()) };
                let found = [(LinkId::SuperUniques, 2u8), (LinkId::MonStats, 1), (LinkId::MonPlace, 0)]
                    .into_iter()
                    .map(|(id, kind)| (ctx.links.name_index(id, text), kind))
                    .find(|&(index, _)| index >= 0);
                match found {
                    Some((index, kind)) => {
                        put(rec, 1, &[kind]);
                        put(rec, 2, &(index as i16).to_le_bytes());
                    }
                    None => ctx.note(Note::UnresolvedName, at.line, at.column.clone(), Some(text)),
                }
            }
            Self::CubeInput => {
                let Some(text) = text.filter(|t| !t.is_empty()) else { return Ok(()) };
                let base = 0x14 + offset * 8;
                if !cube_input(ctx, text, rec, base, at)? {
                    ctx.note(Note::UnresolvedName, at.line, at.column.clone(), Some(text));
                }
            }
            Self::CubeOutput => {
                let Some(text) = text.filter(|t| !t.is_empty()) else { return Ok(()) };
                let base = 0x4c + offset * 0x54;
                if !cube_output(ctx, text, rec, base, at)? {
                    ctx.note(Note::UnresolvedName, at.line, at.column.clone(), Some(text));
                }
            }
            Self::CubeStat => {
                let Some(text) = text.filter(|t| !t.is_empty()) else { return Ok(()) };
                let value = if text[0] == b'-' || text[0].is_ascii_digit() {
                    atoi(text)
                } else {
                    let index = ctx.links.name_index(LinkId::ItemStatCost, text);
                    if index < 0 {
                        ctx.note(Note::UnresolvedName, at.line, at.column.clone(), Some(text));
                    }
                    index.max(0)
                };
                put(rec, 0, &value.to_le_bytes());
            }
        }
        Ok(())
    }
}

fn flags_or(rec: &mut [u8], at: usize, bits: u16) {
    let flags = get_u16(rec, at) as u16 | bits;
    put(rec, at, &flags.to_le_bytes());
}

/// The items row of an item code, or 0 when the code is unknown.
fn item_class(ctx: &Ctx<'_>, code: u32) -> Option<i32> {
    let index = ctx.links.code_index(LinkId::Items, code);
    (index >= 0).then_some(index)
}

/// A field of row `index` of a compiled table.
fn compiled(ctx: &Ctx<'_>, table: &str, stride: usize, index: i32, at: usize, len: usize) -> Vec<u8> {
    let start = 4 + index as usize * stride + at;
    ctx.bins.get(table).and_then(|bin| bin.get(start..start + len)).map_or(vec![0; len], <[u8]>::to_vec)
}

/// The unique (quality 7) or set (quality 5) item named `name`: `(quality, row, item class,
/// level)`.
fn unique_or_set(ctx: &Ctx<'_>, name: &[u8]) -> Option<(u8, i32, i32, u16)> {
    for (id, table, stride, quality, level_at) in
        [(LinkId::UniqueItems, "uniqueitems", 0x14c, 7, 0x34), (LinkId::SetItems, "setitems", 0x1b8, 5, 0x30)]
    {
        let index = ctx.links.name_index(id, name);
        if index >= 0 {
            let code = compiled(ctx, table, stride, index, 0x28, 4);
            let code = u32::from_le_bytes([code[0], code[1], code[2], code[3]]);
            let class = item_class(ctx, code).unwrap_or(0);
            let level = compiled(ctx, table, stride, index, level_at, 2);
            return Some((quality, index, class, u16::from_le_bytes([level[0], level[1]])));
        }
    }
    None
}

fn missing_value(ctx: &mut Ctx<'_>, at: &CellAt, text: &[u8]) -> CompileError {
    ctx.error(ErrorKind::RecipeValueMissing, at.line, at.column.clone(), Some(text))
}

/// Fills recipe input `base`; false when the item is not found.
fn cube_input(ctx: &mut Ctx<'_>, text: &[u8], rec: &mut [u8], base: usize, at: &CellAt) -> Result<bool, CompileError> {
    let cell = unquote(text);
    if cell.is_empty() {
        return Ok(true);
    }
    let mut pieces = Pieces { rest: Some(cell) };
    let item = pieces.next(b",").unwrap_or_default();
    let short = item.len() <= 4;
    if short && item.eq_ignore_ascii_case(b"any") {
        flags_or(rec, base, 1);
        put(rec, base + 2, &0xffffu16.to_le_bytes());
    } else {
        let item_type = if short { ctx.links.code_index(LinkId::ItemTypes, pad_code(item)) } else { -1 };
        if item_type >= 0 {
            flags_or(rec, base, 2);
            put(rec, base + 2, &(item_type as u16).to_le_bytes());
        } else if let Some(class) = short.then(|| item_class(ctx, pad_code(item))).flatten() {
            flags_or(rec, base, 1);
            put(rec, base + 2, &(class as u16).to_le_bytes());
        } else if let Some((quality, index, class, _)) = unique_or_set(ctx, item) {
            flags_or(rec, base, 0x41);
            put(rec, base + 6, &[quality]);
            put(rec, base + 4, &((index + 1) as u16).to_le_bytes());
            put(rec, base + 2, &(class as u16).to_le_bytes());
        } else {
            return Ok(false);
        }
    }
    while let Some(token) = pieces.next(b"=,") {
        if token == b"qty" {
            if pieces.rest.is_none() {
                return Err(missing_value(ctx, at, text));
            }
            let value = pieces.next(b",").unwrap_or_default();
            put(rec, base + 7, &[atoi(value) as u8]);
        } else if let Some(quality) = QUALITIES.iter().position(|q| *q == token) {
            put(rec, base + 6, &[quality as u8 + 1]);
        } else {
            let bit = match token {
                b"nos" => 4,
                b"sock" => 8,
                b"noe" => 0x20,
                b"eth" => 0x10,
                b"upg" => 0x80,
                b"bas" => 0x100,
                b"exc" => 0x200,
                b"eli" => 0x400,
                b"nru" => 0x800,
                _ => return Ok(true),
            };
            flags_or(rec, base, bit);
        }
    }
    Ok(true)
}

/// Fills recipe output `base`; false when the item is not found.
fn cube_output(ctx: &mut Ctx<'_>, text: &[u8], rec: &mut [u8], base: usize, at: &CellAt) -> Result<bool, CompileError> {
    let cell = unquote(text);
    let mut pieces = Pieces { rest: Some(cell) };
    let item = pieces.next(b",").unwrap_or_default();
    let special = if item.eq_ignore_ascii_case(b"Cow Portal") {
        Some(1)
    } else if item.eq_ignore_ascii_case(b"Pandemonium Portal") {
        Some(2)
    } else if item.eq_ignore_ascii_case(b"Pandemonium Finale Portal") {
        Some(3)
    } else if ctx.is_native() && item.eq_ignore_ascii_case(b"Red Portal") {
        Some(4)
    } else if item == b"usetype" {
        Some(0xff)
    } else if item == b"useitem" {
        Some(0xfe)
    } else {
        None
    };
    let short = item.len() <= 4;
    if let Some(kind) = special {
        put(rec, base + 8, &[kind]);
    } else if let Some(class) = short.then(|| item_class(ctx, pad_code(item))).flatten() {
        put(rec, base + 8, &[0xfc]);
        put(rec, base + 2, &(class as u16).to_le_bytes());
    } else {
        let item_type = if short { ctx.links.code_index(LinkId::ItemTypes, pad_code(item)) } else { -1 };
        if item_type >= 0 {
            put(rec, base + 8, &[0xfd]);
            put(rec, base + 2, &(item_type as u16).to_le_bytes());
        } else {
            let Some((quality, index, class, level)) = unique_or_set(ctx, item) else { return Ok(false) };
            flags_or(rec, base, 8);
            put(rec, base + 8, &[0xfc]);
            put(rec, base + 6, &[quality]);
            put(rec, base + 4, &((index + 1) as u16).to_le_bytes());
            put(rec, base + 2, &(class as u16).to_le_bytes());
            put(rec, base + 0xb, &[level as u8]);
            if quality == 5 {
                // A set item output ends here: its modifiers are not read.
                if pieces.rest.is_some() {
                    ctx.note(Note::SetOutputModifiersIgnored, at.line, at.column.clone(), Some(text));
                }
                return Ok(true);
            }
        }
    }
    let mut prefix = base + 0xc;
    let mut suffix = base + 0x12;
    while pieces.rest.is_some() {
        let Some(token) = pieces.next(b"=,") else { break };
        let value = |ctx: &mut Ctx<'_>, pieces: &mut Pieces<'_>| -> Result<i32, CompileError> {
            if pieces.rest.is_none() {
                return Err(missing_value(ctx, at, text));
            }
            Ok(atoi(pieces.next(b",").unwrap_or_default()))
        };
        if special == Some(4) && matches!(token, b"lvl" | b"qty") {
            let byte = u8::try_from(value(ctx, &mut pieces)?).map_err(|_| {
                ctx.error(ErrorKind::ValueOutOfRange { bytes: 1 }, at.line, at.column.clone(), Some(text))
            })?;
            put(rec, base + if token == b"lvl" { 9 } else { 7 }, &[byte]);
        } else if token == b"qty" {
            let qty = value(ctx, &mut pieces)?;
            put(rec, base + 7, &[qty as u8]);
        } else if token == b"pre" {
            let id = value(ctx, &mut pieces)?;
            put(rec, prefix, &(id as u16).to_le_bytes());
            prefix += 2;
        } else if token == b"suf" {
            let id = value(ctx, &mut pieces)?;
            put(rec, suffix, &(id as u16).to_le_bytes());
            suffix += 2;
        } else if let Some(quality) = QUALITIES.iter().position(|q| *q == token) {
            put(rec, base + 6, &[quality as u8 + 1]);
        } else if token == b"sock" {
            flags_or(rec, base, 2);
            let qty = value(ctx, &mut pieces)?;
            put(rec, base + 7, &[qty as u8]);
        } else if token == b"reg" {
            flags_or(rec, base, 0x40);
            put(rec, base + 8, &[0xff]);
        } else {
            let bit = match token {
                b"eth" => 4,
                b"mod" => 1,
                b"uns" => 0x10,
                b"rem" => 0x20,
                b"exc" => 0x80,
                b"eli" => 0x100,
                b"rep" => 0x200,
                b"rch" => 0x400,
                _ => break,
            };
            flags_or(rec, base, bit);
        }
    }
    Ok(true)
}
