//! The load order: which tables compile, with which columns and record size, and which lookups
//! exist when each one compiles.

use super::excel::{Field, FieldType, Sheet, compile_fields, compile_sheet};
use super::fields::*;
use super::link::{LinkId, NAME_LEN};
use super::{CompileError, CompiledTables, Ctx, ErrorKind, native_fields};

/// One step of the load order.
enum Step {
    /// Creates empty lookups.
    Create(&'static [LinkId]),
    /// Drops lookups.
    Remove(&'static [LinkId]),
    /// Compiles `<source>.txt` into `<name>.bin`.
    Table { name: &'static str, source: &'static str, fields: &'static [Field], stride: usize, staging: bool },
    /// Writes a formula bytecode file when it holds anything.
    Code(&'static str),
    /// Adds the five skill range codes.
    SkillRanges,
    /// Adds each compiled row's name at `at` to `link`.
    Names { link: LinkId, table: &'static str, stride: usize, at: usize },
    /// Adds the treasure class names: the empty name, then the generated item type classes.
    ItemTypeTreasureClasses,
    /// Adds the treasure class names of `treasureclassex` up to the first unnamed row.
    TreasureClassNames,
    /// Fails when one of the files is present.
    Refuse(&'static [&'static str]),
}

const fn table(name: &'static str, fields: &'static [Field], stride: usize) -> Step {
    Step::Table { name, source: name, fields, stride, staging: false }
}

/// Populates a lookup before the same sheet is compiled with its full layout.
const fn header(name: &'static str, fields: &'static [Field], stride: usize) -> Step {
    Step::Table { name, source: name, fields, stride, staging: true }
}

use LinkId as K;

const ORDER: &[Step] = &[
    Step::Create(&[K::CompCode]),
    table("compcode", COMPCODE, 4),
    Step::Create(&[K::PlayerClass]),
    table("playerclass", PLAYERCLASS, 4),
    Step::Create(&[K::BodyLocs]),
    table("bodylocs", BODYLOCS, 4),
    Step::Create(&[K::StorePage]),
    table("storepage", STOREPAGE, 4),
    Step::Create(&[K::ElemTypes]),
    table("elemtypes", ELEMTYPES, 4),
    Step::Create(&[K::HitClass]),
    table("hitclass", HITCLASS, 4),
    Step::Create(&[K::Colors]),
    table("colors", COLORS, 4),
    Step::Create(&[K::HireDesc]),
    table("hiredesc", HIREDESC, 4),
    Step::Create(&[K::MonMode]),
    header("monmode", MONMODE_SMALL, 4),
    Step::Create(&[K::PlrMode]),
    header("plrmode", PLRMODE_SMALL, 4),
    Step::Create(&[K::MonAi]),
    table("monai", MONAI, 2),
    Step::Create(&[K::MonPlace]),
    table("monplace", MONPLACE, 2),
    Step::Create(&[K::SkillCalc]),
    table("skillcalc", SKILLCALC, 4),
    Step::Create(&[K::MissCalc]),
    table("misscalc", MISSCALC, 4),
    Step::Create(&[K::SkillsHeader]),
    header("skills", SKILLS_HEADER, 2),
    Step::Create(&[K::Events]),
    table("events", EVENTS, 2),
    Step::Create(&[K::ItemTypes]),
    table("itemtypes", ITEMTYPES, 0xe4),
    Step::Create(&[K::MonType]),
    table("montype", MONTYPE, 0xc),
    Step::Create(&[K::Sounds]),
    table("sounds", SOUNDS, 2),
    Step::Create(&[K::PetType]),
    table("pettype", PETTYPE, 0xe0),
    Step::Create(&[K::Overlay]),
    table("overlay", OVERLAY, 0x84),
    Step::Create(&[K::ItemStatCost]),
    table("itemstatcost", ITEMSTATCOST, 0x144),
    Step::Create(&[K::Properties]),
    table("properties", PROPERTIES, 0x2e),
    table("propertygroups", &[], crate::properties::PROPERTY_GROUP_STRIDE),
    Step::Create(&[K::Missiles]),
    table("missiles", MISSILES, 0x1a4),
    Step::Code("misscode"),
    Step::Create(&[K::States]),
    table("states", STATES, 0x3c),
    Step::Create(&[K::SkillRange]),
    Step::SkillRanges,
    Step::Create(&[K::SkillMonStats]),
    header("monstats", MONSTATS_HEADER, 2),
    Step::Create(&[K::SkillSkillDesc]),
    header("skilldesc", SKILLDESC_HEADER, 2),
    Step::Create(&[K::Skills]),
    table("skills", SKILLS, 0x23c),
    Step::Create(&[K::SkillDesc]),
    table("skilldesc", SKILLDESC, 0x120),
    Step::Remove(&[K::SkillRange, K::SkillMonStats, K::SkillSkillDesc]),
    Step::Code("skillscode"),
    Step::Code("skilldesccode"),
    table("charstats", CHARSTATS, 0xc4),
    table("arena", ARENA, 0x1c),
    table("chartemplate", CHARTEMPLATE, 0xf0),
    Step::Create(&[K::Items]),
    table("weapons", ITEMS, 0x1a8),
    table("armor", ITEMS, 0x1a8),
    table("misc", ITEMS, 0x1a8),
    Step::Code("itemscode"),
    table("magicsuffix", MAGIC_AFFIXES, 0x90),
    table("magicprefix", MAGIC_AFFIXES, 0x90),
    table("automagic", MAGIC_AFFIXES, 0x90),
    table("raresuffix", RARE_AFFIXES, 0x48),
    table("rareprefix", RARE_AFFIXES, 0x48),
    Step::Create(&[K::UniqueItems]),
    table("uniqueitems", UNIQUEITEMS, 0x14c),
    Step::Names { link: K::UniqueItems, table: "uniqueitems", stride: 0x14c, at: 2 },
    Step::Create(&[K::Sets]),
    table("sets", SETS, 0x128),
    Step::Create(&[K::SetItems]),
    table("setitems", SETITEMS, 0x1b8),
    Step::Names { link: K::SetItems, table: "setitems", stride: 0x1b8, at: 2 },
    table("gems", GEMS, 0xc0),
    table("books", BOOKS, 0x20),
    table("qualityitems", QUALITYITEMS, 0x70),
    table("lowqualityitems", LOWQUALITYITEMS, 0x22),
    Step::Refuse(&["runessrv.txt", "runessrv.bin", "runessrv.xls"]),
    Step::Create(&[K::Runes]),
    table("runes", RUNES, 0x120),
    table("itemratio", ITEMRATIO, 0x44),
    table("gamble", GAMBLE, 0xc),
    table("plrtype", TOK_PLR, 0x34),
    table("plrmode", TOK_PLR, 0x34),
    table("monmode", TOK_MONMODE, 0x34),
    table("objtype", TOK_OBJ, 0x34),
    table("objmode", TOK_OBJ, 0x34),
    table("composit", COMPOSIT, 0x34),
    table("armtype", ARMTYPE, 0x34),
    table("experience", EXPERIENCE, 0x20),
    table("uniquetitle", UNIQUE_NAMES, 2),
    table("uniqueprefix", UNIQUE_NAMES, 2),
    table("uniquesuffix", UNIQUE_NAMES, 2),
    table("uniqueappellation", UNIQUE_NAMES, 2),
    table("monlvl", MONLVL, 0x78),
    Step::Create(&[K::TreasureClasses]),
    Step::ItemTypeTreasureClasses,
    table("treasureclassex", TREASURECLASSEX, 0x2e0),
    Step::TreasureClassNames,
    Step::Create(&[K::MonStats2]),
    table("monstats2", MONSTATS2, 0x134),
    Step::Create(&[K::MonProp]),
    table("monprop", MONPROP, 0x138),
    Step::Create(&[K::MonSounds]),
    table("monsounds", MONSOUNDS, 0x94),
    Step::Create(&[K::MonSeq]),
    table("monseq", MONSEQ, 6),
    Step::Create(&[K::MonStats]),
    table("monstats", MONSTATS, 0x1a8),
    Step::Create(&[K::MonUmod]),
    table("monumod", MONUMOD, 0x20),
    Step::Create(&[K::SuperUniques]),
    table("superuniques", SUPERUNIQUES, 0x34),
    table("monpreset", MONPRESET, 4),
    table("hireling", HIRELING, 0x118),
    table("npc", NPC, 0x4c),
    table("monequip", MONEQUIP, 0x1c),
    table("levels", LEVELS, 0x220),
    Step::Table { name: "leveldefs", source: "levels", fields: LEVELDEFS, stride: 0x9c, staging: false },
    table("lvltypes", LVLTYPES, 0x788),
    table("lvlprest", LVLPREST, 0x1b0),
    table("lvlwarp", LVLWARP, 0x30),
    table("lvlmaze", LVLMAZE, 0x1c),
    table("lvlsub", LVLSUB, 0x15c),
    table("automap", AUTOMAP, 0x2c),
    Step::Create(&[K::Objects]),
    table("objects", OBJECTS, 0x1c0),
    table("objpreset", native_fields::OBJPRESET, 12),
    Step::Remove(&[K::Objects]),
    table("objgroup", OBJGROUP, 0x34),
    table("shrines", SHRINES, 0xb8),
    table("inventory", INVENTORY, 0xf0),
    table("belts", BELTS, 0x108),
    table("monitempercent", MONITEMPERCENT, 4),
    Step::Refuse(&["cubeserver.bin", "cubeserver.txt"]),
    table("cubemain", CUBEMAIN, 0x148),
    table("difficultylevels", DIFFICULTYLEVELS, 0x58),
    Step::Remove(&[K::Sounds]),
];

/// Classic output names in load order, without extensions. A name compiled twice appears once.
pub const TABLES: &[&str] = &[
    "compcode", "playerclass", "bodylocs", "storepage", "elemtypes", "hitclass", "colors", "hiredesc",
    "monmode", "plrmode", "monai", "monplace", "skillcalc", "misscalc", "skills", "events", "itemtypes",
    "montype", "sounds", "pettype", "overlay", "itemstatcost", "properties", "missiles", "misscode", "states",
    "monstats", "skilldesc", "skillscode", "skilldesccode", "charstats", "arena", "chartemplate", "weapons",
    "armor", "misc", "itemscode", "magicsuffix", "magicprefix", "automagic", "raresuffix", "rareprefix",
    "uniqueitems", "sets", "setitems", "gems", "books", "qualityitems", "lowqualityitems", "runes", "itemratio",
    "gamble", "plrtype", "objtype", "objmode", "composit", "armtype", "experience", "uniquetitle",
    "uniqueprefix", "uniquesuffix", "uniqueappellation", "monlvl", "treasureclassex", "monstats2", "monprop",
    "monsounds", "monseq", "monumod", "superuniques", "monpreset", "hireling", "npc", "monequip", "levels",
    "leveldefs", "lvltypes", "lvlprest", "lvlwarp", "lvlmaze", "lvlsub", "automap", "objects", "objgroup",
    "shrines", "inventory", "belts", "monitempercent", "cubemain", "difficultylevels",
];

/// The skill range codes, in the order they are added.
const SKILL_RANGES: [&[u8; 4]; 5] = [b"none", b"h2h ", b"rng ", b"both", b"loc "];

fn native_only(name: &str) -> bool {
    matches!(name, "propertygroups" | "objpreset")
}

/// The text tables [`compile_all`] reads, in load order, by file name.
pub fn source_files() -> impl Iterator<Item = String> {
    ORDER.iter().filter_map(|step| match step {
        Step::Table { source, .. } if !native_only(source) => Some(format!("{source}.txt")),
        _ => None,
    })
}

/// Compiles every table. `source` returns the bytes of a file such as `weapons.txt`, or `None`
/// when it has none; `strings` returns the string id of a key, or 0 when the key is unknown.
pub fn compile_all(source: &mut dyn FnMut(&str) -> Option<Vec<u8>>, strings: &dyn Fn(&[u8]) -> u16) -> CompiledTables {
    compile(Ctx::new(strings), source)
}

/// Legacy text overrides must pass the loader's record count checks before later tables can use them.
pub(crate) fn compile_legacy_overrides(
    source: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
    strings: &dyn Fn(&[u8]) -> u16,
) -> CompiledTables {
    compile(Ctx { legacy_limits: true, ..Ctx::new(strings) }, source)
}

/// Inclusive maxima for tables whose loaders stop on an excessive row count.
fn legacy_row_limit(name: &str) -> Option<usize> {
    match name {
        "pettype" | "states" => Some(0xff),
        "itemstatcost" => Some(0x1ff),
        "levels" => Some(0x3ff),
        "skills" | "skilldesc" | "monstats" | "monequip" | "uniqueitems" | "sets" | "setitems" => Some(0x7ffe),
        _ => None,
    }
}

/// Compile the native D2R bank. Only top-level text files are requested. Output names
/// ending in `_ext.bin` hold additional fields indexed by the same row as the main record.
pub fn compile_native(source: &mut dyn FnMut(&str) -> Option<Vec<u8>>, strings: &dyn Fn(&[u8]) -> u16) -> CompiledTables {
    compile(Ctx::native(strings), source)
}

fn compile(mut ctx: Ctx<'_>, source: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> CompiledTables {
    let error = run(&mut ctx, source).err();
    let bins = std::mem::take(&mut ctx.bins).into_iter().map(|(name, bin)| (format!("{name}.bin"), bin)).collect();
    CompiledTables { bins, notes: std::mem::take(&mut ctx.notes), error }
}

fn store_records(ctx: &mut Ctx<'_>, name: &str, count: u32, records: Vec<u8>) {
    let mut bin = Vec::with_capacity(4 + records.len());
    bin.extend_from_slice(&count.to_le_bytes());
    bin.extend_from_slice(&records);
    ctx.bins.insert(name.to_owned(), bin);
}

fn run(ctx: &mut Ctx<'_>, source: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Result<(), CompileError> {
    for step in ORDER {
        match step {
            Step::Create(ids) => ids.iter().for_each(|&id| ctx.links.create(id)),
            Step::Remove(ids) => ids.iter().for_each(|&id| ctx.links.remove(id)),
            &Step::Table { name, source: file, fields, stride, staging } => {
                if native_only(name) && !ctx.is_native() {
                    continue;
                }
                // Native hirelings carry a string key directly. The other retired tables
                // have no native records and remain absent even for a raw binary install.
                if ctx.is_native() && matches!(name, "hiredesc" | "arena" | "chartemplate" | "uniquetitle" | "monitempercent") {
                    continue;
                }
                ctx.file = format!("{file}.txt");
                let Some(txt) = source(&ctx.file) else {
                    if native_only(name) {
                        store_records(ctx, name, 0, Vec::new());
                        continue;
                    }
                    return Err(ctx.error(ErrorKind::MissingFile, None, None, None));
                };
                let sheet = Sheet::parse(ctx, &txt)?;
                let count = u32::try_from(sheet.rows()).map_err(|_| {
                    ctx.error(ErrorKind::TableCapacity { rows: sheet.rows(), stride }, None, None, None)
                })?;
                let extension = if ctx.is_native() && !staging { native_fields::extension(name, stride) } else { None };
                let (fields, stride) = if ctx.is_native() {
                    native_fields::layout(name, fields, stride)
                } else {
                    (fields, stride)
                };
                let records = match extension {
                    None if staging && ctx.is_native() => compile_fields(ctx, &sheet, fields, stride, None)?,
                    Some((_, extra, _)) => compile_fields(ctx, &sheet, fields, stride, Some(extra))?,
                    None => compile_sheet(ctx, &sheet, fields, stride)?,
                };
                store_records(ctx, name, count, records);
                // Preliminary name lookups have no row check. Count the completed records,
                // including duplicate keys and excluding dropped Expansion rows.
                if ctx.legacy_limits
                    && !staging
                    && let Some(limit) = legacy_row_limit(name)
                    && sheet.rows() > limit
                {
                    let kind = ErrorKind::TooManyRows { count: sheet.rows(), limit };
                    return Err(ctx.error(kind, sheet.line(limit), None, None));
                }
                if let Some((extra_name, extra, stride)) = extension {
                    let records = compile_fields(ctx, &sheet, extra, stride, None)?;
                    store_records(ctx, extra_name, count, records);
                }
                if ctx.is_native() {
                    // Fixed-width display names can share a prefix. Link the original keys.
                    let (id, column) = match name {
                        "treasureclassex" => (K::TreasureClasses, "Treasure Class"),
                        "uniqueitems" => (K::UniqueItems, "index"),
                        "setitems" => (K::SetItems, "index"),
                        "objects" => (K::Objects, "Class"),
                        _ => continue,
                    };
                    let link = ctx.links.get_mut(id).expect("created above");
                    for key in sheet.column(column) {
                        link.add_name(key).expect("a name lookup");
                    }
                }
            }
            Step::Code(name) => {
                let code = match *name {
                    "misscode" => &ctx.code.missiles,
                    "skillscode" => &ctx.code.skills,
                    "skilldesccode" => &ctx.code.skill_desc,
                    _ => &ctx.code.items,
                };
                if !code.is_empty() {
                    let code = code.clone();
                    ctx.bins.insert((*name).to_owned(), code);
                }
            }
            Step::SkillRanges => {
                let link = ctx.links.get_mut(K::SkillRange).expect("created above");
                for code in SKILL_RANGES {
                    link.add_code(u32::from_le_bytes(*code)).expect("a fresh code lookup");
                }
            }
            Step::Names { .. } | Step::TreasureClassNames | Step::Refuse(_) if ctx.is_native() => continue,
            &Step::Names { link, table, stride, at } => {
                let names: Vec<Vec<u8>> = rows(ctx, table, stride).map(|row| c_string(&row[at.min(row.len())..])).collect();
                let link = ctx.links.get_mut(link).expect("created above");
                for name in names {
                    link.add_name(&name).expect("a name lookup");
                }
            }
            Step::ItemTypeTreasureClasses => item_type_treasure_classes(ctx),
            Step::TreasureClassNames => {
                let names: Vec<Vec<u8>> = rows(ctx, "treasureclassex", 0x2e0)
                    .map(|row| c_string(row))
                    .take_while(|name| !name.is_empty())
                    .collect();
                let link = ctx.links.get_mut(K::TreasureClasses).expect("created above");
                for name in names {
                    link.add_name(&name).expect("a name lookup");
                }
            }
            Step::Refuse(files) => {
                for &file in *files {
                    if source(file).is_some() {
                        ctx.file = file.to_owned();
                        return Err(ctx.error(ErrorKind::ConflictingFile { file: file.to_owned() }, None, None, None));
                    }
                }
            }
        }
    }
    Ok(())
}

/// The rows of a compiled table, each running to the end of the output so a text field may be
/// read past its record.
fn rows<'b>(ctx: &'b Ctx<'_>, table: &str, stride: usize) -> impl Iterator<Item = &'b [u8]> {
    let bin = ctx.bins.get(table).map_or(&[][..], Vec::as_slice);
    let count = bin.get(..4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])) as usize;
    (0..count).filter_map(move |row| bin.get(4 + row * stride..))
}

/// The bytes up to the first NUL, at most a lookup name long.
fn c_string(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().take_while(|&&b| b != 0).take(NAME_LEN).copied().collect()
}

/// The empty class, then for every item type that has treasure classes the classes named by its
/// code and each level step from 3 to 96.
fn item_type_treasure_classes(ctx: &mut Ctx<'_>) {
    let mut names = vec![Vec::new()];
    let rows: Vec<bool> = rows(ctx, "itemtypes", 0xe4).map(|row| row.get(0x1d).is_some_and(|&b| b != 0)).collect();
    let item_types = ctx.links.get(K::ItemTypes);
    for (index, has_classes) in rows.into_iter().enumerate() {
        if !has_classes {
            continue;
        }
        for step in (3..=96).step_by(3) {
            if let Some(code) = item_types.and_then(|link| link.code_of(index as i32)) {
                let mut name = code;
                name.extend_from_slice(step.to_string().as_bytes());
                name.truncate(0x1f);
                names.push(name);
            }
        }
    }
    let link = ctx.links.get_mut(K::TreasureClasses).expect("created above");
    for name in names {
        link.add_name(&name).expect("a name lookup");
    }
}

/// The columns whose field covers byte `offset` of a record of output `table`, for reports.
pub fn columns_at(table: &str, offset: usize) -> Vec<&'static str> {
    let fields = ORDER.iter().rev().find_map(|step| match step {
        Step::Table { name, fields, .. } if *name == table => Some(*fields),
        _ => None,
    });
    let Some(fields) = fields else { return Vec::new() };
    fields
        .iter()
        .filter(|field| {
            let start = field.offset as usize;
            let len = match field.ty {
                FieldType::Ascii | FieldType::Ascii2 | FieldType::NameI => field.size as usize + 1,
                FieldType::Bit => (field.size as usize >> 3) + 1,
                FieldType::Int
                | FieldType::UInt
                | FieldType::Raw4
                | FieldType::Code4
                | FieldType::CodeInt
                | FieldType::NameIInt
                | FieldType::NameInt => 4,
                FieldType::Short
                | FieldType::Code2
                | FieldType::CodeShort
                | FieldType::NameIWord
                | FieldType::NameShort
                | FieldType::KeyWord => 2,
                FieldType::LinkerBit | FieldType::LinkerUnk | FieldType::LinkerInt => 0,
                _ => 1,
            };
            (start..start + len.max(1)).contains(&offset)
        })
        .map(|field| field.name)
        .collect()
}
