//! Synthetic tables exercising the text reader, the column map, the cell types, formulas and
//! recipe cells.

use super::calc::{self, CalcKind};
use super::excel::{Field, FieldType as T, Link as L, Sheet, compile_sheet, parse_number};
use super::link::{LinkId, Links, pad_code};
use super::linkers::{Linker, atoi};
use super::{CellAt, CompileError, Ctx, Diagnostic, ErrorKind, Note, compile_all};

fn no_strings(_: &[u8]) -> u16 {
    0
}

/// Compiles `txt` with `fields` after `setup` prepares the lookups.
fn compile_with(
    txt: &str,
    fields: &[Field],
    stride: usize,
    setup: impl FnOnce(&mut Links),
) -> (Result<(usize, Vec<u8>), CompileError>, Vec<Diagnostic>, Links) {
    let strings = |key: &[u8]| if key == b"known" { 42 } else { 0 };
    let mut ctx = Ctx::new(&strings);
    ctx.file = "test.txt".to_owned();
    setup(&mut ctx.links);
    let result = Sheet::parse(&mut ctx, txt.as_bytes())
        .and_then(|sheet| compile_sheet(&mut ctx, &sheet, fields, stride).map(|records| (sheet.rows(), records)));
    (result, ctx.notes, ctx.links)
}

fn compile(txt: &str, fields: &[Field], stride: usize) -> (Result<(usize, Vec<u8>), CompileError>, Vec<Diagnostic>) {
    let (result, notes, _) = compile_with(txt, fields, stride, |_| {});
    (result, notes)
}

fn records(txt: &str, fields: &[Field], stride: usize) -> Vec<u8> {
    compile(txt, fields, stride).0.unwrap().1
}

const NAME_VALUE: &[Field] = &[
    Field::new("name", T::Ascii, 3, 0, L::None),
    Field::new("value", T::Int, 0, 4, L::None),
];

#[test]
fn reads_rows_into_records() {
    let (result, notes) = compile("name\tvalue\r\nab\t7\r\ncd\t-2\r\n", NAME_VALUE, 8);
    let (rows, bytes) = result.unwrap();
    assert_eq!(rows, 2);
    assert_eq!(bytes, [b'a', b'b', 0, 0, 7, 0, 0, 0, b'c', b'd', 0, 0, 0xfe, 0xff, 0xff, 0xff]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn matches_columns_without_case_and_reports_unknown_and_missing_ones() {
    let fields = &[
        Field::new("name", T::Ascii, 3, 0, L::None),
        Field::new("value", T::Int, 0, 4, L::None),
        Field::new("missing", T::NameInt, 0, 8, L::Table(LinkId::Colors)),
    ];
    let (result, notes) = compile("NAME\tExtra\tVALUE\r\nab\tzz\t5\r\n", fields, 12);
    let (_, bytes) = result.unwrap();
    assert_eq!(&bytes[..8], &[b'a', b'b', 0, 0, 5, 0, 0, 0]);
    assert_eq!(&bytes[8..], &[0xff; 4], "a missing name column defaults to -1");
    assert!(notes.iter().any(|n| n.note == Note::IgnoredColumn && n.at.column.as_deref() == Some("Extra")));
    assert!(notes.iter().any(|n| n.note == Note::DefaultedField { field: "missing" }));
}

#[test]
fn defaults_follow_the_field_type() {
    let fields = &[
        Field::new("key", T::Int, 0, 0, L::None),
        Field::new("a", T::CodeShort, 0, 4, L::Table(LinkId::Colors)),
        Field::new("b", T::CodeChar, 0, 6, L::Table(LinkId::Colors)),
        Field::new("c", T::Short, 0, 8, L::None),
        Field::new("d", T::Bit, 3, 10, L::None),
    ];
    let txt = "key\r\n1\r\n";
    let (result, _, _) = compile_with(txt, fields, 12, |links| links.create(LinkId::Colors));
    let (_, bytes) = result.unwrap();
    assert_eq!(bytes, [1, 0, 0, 0, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0]);
}

#[test]
fn blank_cells_take_the_empty_value() {
    let fields = &[
        Field::new("n", T::Int, 0, 0, L::None),
        Field::new("b", T::Bool, 0, 4, L::None),
        Field::new("t", T::Ascii, 3, 5, L::None),
        Field::new("c", T::CodeInt, 0, 12, L::Table(LinkId::Colors)),
    ];
    let (result, notes, _) = compile_with("n\tb\tt\tc\r\n\t\t\t\r\n", fields, 16, |links| links.create(LinkId::Colors));
    let (_, bytes) = result.unwrap();
    assert_eq!(&bytes[..12], &[0; 12]);
    assert_eq!(&bytes[12..], &[0xff; 4]);
    assert!(notes.is_empty(), "blank cells are not reported: {notes:?}");
}

#[test]
fn a_bool_cell_writes_only_when_it_has_text() {
    // Both columns write the same byte: a blank cell in the later column keeps the earlier value.
    let fields = &[Field::new("b", T::Bool, 0, 0, L::None), Field::new("b2", T::Bool, 0, 0, L::None)];
    assert_eq!(records("b2\tb\r\n9\t\r\n", fields, 1), [9]);
    assert_eq!(records("b2\tb\r\n9\t3\r\n", fields, 1), [3]);
}

#[test]
fn duplicate_column_names_bind_the_last_field_first() {
    let fields = &[Field::new("v", T::Char, 0, 0, L::None), Field::new("v", T::Char, 0, 1, L::None)];
    assert_eq!(records("v\tv\r\n1\t2\r\n", fields, 2), [2, 1]);
}

#[test]
fn drops_expansion_rows() {
    let txt = "name\tvalue\r\nab\t1\r\nExpansion\t\r\ncd\t2\r\nexpansion\t3\r\nExpansions\t4\r\n";
    let (result, notes) = compile(txt, NAME_VALUE, 8);
    let (rows, bytes) = result.unwrap();
    assert_eq!(rows, 4);
    assert_eq!(&bytes[8..12], b"cd\0\0");
    assert_eq!(&bytes[16..19], b"exp", "only the exact name is dropped");
    let dropped: Vec<_> = notes.iter().filter(|n| n.note == Note::ExpansionRow).collect();
    assert_eq!(dropped.len(), 1);
    assert_eq!(dropped[0].at.line, Some(3));
}

#[test]
fn quotes_are_ordinary_text() {
    let fields = &[Field::new("t", T::Ascii, 7, 0, L::None)];
    assert_eq!(records("t\r\n\"a,b\"\r\n", fields, 8), *b"\"a,b\"\0\0\0");
}

#[test]
fn a_trailing_header_tab_is_an_unnamed_column() {
    let (result, notes) = compile("name\tvalue\t\r\nab\t1\t\r\n", NAME_VALUE, 8);
    assert_eq!(result.unwrap().1, [b'a', b'b', 0, 0, 1, 0, 0, 0]);
    assert!(notes.iter().any(|n| n.note == Note::IgnoredColumn && n.at.column.as_deref() == Some("")));
}

#[test]
fn rows_must_hold_as_many_cells_as_the_header() {
    let (result, _) = compile("name\tvalue\r\nab\t1\r\ncd\t2\t\r\n", NAME_VALUE, 8);
    let error = result.unwrap_err();
    assert_eq!(error.kind, ErrorKind::RowShape { expected: 2, found: 3 });
    assert_eq!(error.at.line, Some(3));
    let (result, _) = compile("name\tvalue\r\nab\r\ncd\t2\r\n", NAME_VALUE, 8);
    let error = result.unwrap_err();
    assert_eq!(error.kind, ErrorKind::RowShape { expected: 2, found: 1 });
    assert_eq!(error.at.line, Some(2));
}

#[test]
fn line_feeds_alone_read_as_crlf() {
    let (crlf, crlf_notes) = compile("name\tvalue\r\nab\t7\r\ncd\t-2\r\n", NAME_VALUE, 8);
    assert!(!crlf_notes.iter().any(|d| d.note == Note::LfLineEnds));
    for txt in ["name\tvalue\nab\t7\ncd\t-2\n", "name\tvalue\r\nab\t7\ncd\t-2\r\n"] {
        let (result, notes) = compile(txt, NAME_VALUE, 8);
        assert_eq!(result.as_ref().ok(), crlf.as_ref().ok());
        assert_eq!(notes.iter().filter(|d| d.note == Note::LfLineEnds).count(), 1);
    }
}

#[test]
fn line_ends_must_not_be_cr_alone() {
    let (result, _) = compile("name\tvalue\r\nab\t1\rcd\t2\r\n", NAME_VALUE, 8);
    let error = result.unwrap_err();
    assert_eq!(error.kind, ErrorKind::BareCarriageReturn);
    assert_eq!(error.at.line, Some(2));
    let (result, _) = compile("name\tvalue\r\n", NAME_VALUE, 8);
    assert_eq!(result.unwrap_err().kind, ErrorKind::NoRows);
}

#[test]
fn an_unterminated_last_line_is_not_compiled() {
    let (result, notes) = compile("name\tvalue\r\nab\t1\r\ncd\t2", NAME_VALUE, 8);
    let (rows, bytes) = result.unwrap();
    assert_eq!(rows, 1);
    assert_eq!(bytes.len(), 8);
    assert!(notes.iter().any(|n| n.note == Note::UnterminatedLastLine && n.at.line == Some(3)));
}

#[test]
fn numbers_take_every_byte_as_a_digit() {
    assert_eq!(parse_number(b""), 0);
    assert_eq!(parse_number(b"123"), 123);
    assert_eq!(parse_number(b"-45"), -45);
    assert_eq!(parse_number(b"1a"), 10 + (b'a' as i32 - b'0' as i32));
    assert_eq!(parse_number(b" 7"), -153);
    assert_eq!(parse_number(b"4294967297"), 1, "wraps");
    assert_eq!(atoi(b" -12x"), -12);
    assert_eq!(atoi(b"99999999999"), i32::MAX);
    assert_eq!(atoi(b"abc"), 0);
}

#[test]
fn text_fields_end_with_a_terminator_past_their_size() {
    // The number column is read first; the text column's terminator then lands on its low byte.
    let fields = &[Field::new("t", T::Ascii, 4, 0, L::None), Field::new("n", T::Int, 0, 4, L::None)];
    assert_eq!(records("n\tt\r\n258\tabcdefg\r\n", fields, 8), [b'a', b'b', b'c', b'd', 0, 1, 0, 0]);
    assert_eq!(records("t\tn\r\nabcdefg\t258\r\n", fields, 8), [b'a', b'b', b'c', b'd', 2, 1, 0, 0]);
}

#[test]
fn codes_are_added_and_duplicates_bumped() {
    let fields = &[Field::new("code", T::Code4, 0, 0, L::Table(LinkId::Colors))];
    let (result, notes, links) = compile_with("code\r\nab\r\nab\r\nwhit\r\n", fields, 4, |l| l.create(LinkId::Colors));
    assert_eq!(result.unwrap().1, *b"ab  ab  whit");
    let colors = links.get(LinkId::Colors).unwrap();
    assert_eq!(colors.find_code(pad_code(b"ab")).unwrap(), 0);
    assert_eq!(colors.find_code(pad_code(b"ab") + 1).unwrap(), 1);
    assert_eq!(colors.code_of(2).unwrap(), b"whit");
    assert!(notes.iter().any(|n| n.note == Note::DuplicateCode { link: LinkId::Colors } && n.at.line == Some(3)));
}

#[test]
fn lookups_resolve_and_report_unknown_names() {
    let fields = &[
        Field::new("id", T::NameIWord, 0, 0, L::Table(LinkId::MonAi)),
        Field::new("code", T::CodeChar, 0, 2, L::Table(LinkId::Colors)),
        Field::new("other", T::NameShort, 0, 4, L::Table(LinkId::MonAi)),
    ];
    let setup = |links: &mut Links| {
        links.create(LinkId::MonAi);
        links.create(LinkId::Colors);
        links.get_mut(LinkId::Colors).unwrap().add_code(pad_code(b"red")).unwrap();
    };
    let txt = "id\tcode\tother\r\nZombie\tred\tzombie\r\nSkel\tblu\tnobody\r\nzombie\tred\t\r\n";
    let (result, notes, links) = compile_with(txt, fields, 6, setup);
    let bytes = result.unwrap().1;
    assert_eq!(&bytes[..6], &[0, 0, 0, 0, 0, 0]);
    assert_eq!(&bytes[6..12], &[1, 0, 0xff, 0, 0xff, 0xff]);
    assert_eq!(&bytes[12..18], &[0, 0, 0, 0, 0xff, 0xff], "an existing name is found again");
    assert_eq!(links.get(LinkId::MonAi).unwrap().records(), 2);
    let unresolved: Vec<_> = notes.iter().filter(|n| matches!(n.note, Note::UnresolvedLookup { .. })).collect();
    assert_eq!(unresolved.len(), 2, "{notes:?}");
    assert_eq!(unresolved[0].at.value.as_deref(), Some("blu"));
    assert_eq!(unresolved[1].at.column.as_deref(), Some("other"));
}

#[test]
fn a_missing_lookup_is_an_error() {
    let fields = &[Field::new("code", T::Code4, 0, 0, L::Table(LinkId::Colors))];
    let (result, _) = compile("code\r\nab\r\n", fields, 4);
    assert_eq!(result.unwrap_err().kind, ErrorKind::MissingLookup { link: LinkId::Colors });
}

#[test]
fn bits_and_string_keys() {
    let fields = &[
        Field::new("flag", T::Bit, 9, 0, L::None),
        Field::new("off", T::Bit, 0, 0, L::None),
        Field::new("name", T::KeyWord, 0, 2, L::StringId),
        Field::new("other", T::KeyWord, 0, 4, L::StringId),
    ];
    assert_eq!(records("off\tflag\tname\tother\r\n0\t1\tknown\tmissing\r\n", fields, 6), [0, 2, 42, 0, 0x06, 0x15]);
}

#[test]
fn errors_name_the_file_line_column_and_cell() {
    let fields = &[Field::new("item", T::LinkerBit, 0, 0, L::Linker(Linker::CubeInput))];
    let setup = |links: &mut Links| {
        links.create(LinkId::ItemTypes);
        links.create(LinkId::Items);
        links.get_mut(LinkId::Items).unwrap().add_code(pad_code(b"r01")).unwrap();
    };
    let (result, _, _) = compile_with("item\r\nr01,qty\r\n", fields, 0x148, setup);
    let error = result.unwrap_err();
    assert_eq!(error.kind, ErrorKind::RecipeValueMissing);
    assert_eq!(error.to_string(), "test.txt line 2 column \"item\" value \"r01,qty\": a recipe modifier has no value");
}

#[test]
fn a_missing_file_stops_the_compile() {
    let compiled = compile_all(&mut |_| None, &no_strings);
    let error = compiled.error.unwrap();
    assert_eq!(error.kind, ErrorKind::MissingFile);
    assert_eq!(error.at.file, "compcode.txt");
    assert!(compiled.bins.is_empty());
}

#[test]
fn the_first_tables_compile_from_a_source() {
    let mut source = |file: &str| match file {
        "compcode.txt" => Some(b"component\tcode\r\nhead\thd\r\nExpansion\r\ntorso\ttr\r\n".to_vec()),
        _ => None,
    };
    let compiled = compile_all(&mut source, &no_strings);
    assert_eq!(compiled.bins["compcode.bin"], [2, 0, 0, 0, b'h', b'd', b' ', b' ', b't', b'r', b' ', b' ']);
    assert_eq!(compiled.error.unwrap().at.file, "playerclass.txt");
}

fn calc_links() -> Links {
    let mut links = Links::default();
    links.create(LinkId::SkillCalc);
    links.get_mut(LinkId::SkillCalc).unwrap().add_code(pad_code(b"ln12")).unwrap();
    links.create(LinkId::Skills);
    links.get_mut(LinkId::Skills).unwrap().add_name(b"Fire Bolt").unwrap();
    links.create(LinkId::ItemStatCost);
    links.get_mut(LinkId::ItemStatCost).unwrap().add_name(b"strength").unwrap();
    links
}

#[test]
fn formulas_fold_constants() {
    let links = Links::default();
    let skills = |text: &str| calc::compile(text.as_bytes(), CalcKind::Skills, &links);
    assert_eq!(skills("1+2*3"), [7, 7, 0]);
    assert_eq!(skills("(1+2)*3"), [7, 9, 0]);
    assert_eq!(skills("2^3"), [7, 8, 0]);
    assert_eq!(skills("-5"), [7, 0xfb, 0]);
    assert_eq!(skills("10/0"), [7, 0, 0]);
    assert_eq!(skills("3>3"), [7, 0, 0]);
    assert_eq!(skills("3>=3"), [7, 1, 0]);
    assert_eq!(skills("2<3"), [7, 1, 0]);
    assert_eq!(skills("1?2:3"), [7, 2, 0]);
    assert_eq!(skills("300"), [8, 0x2c, 1, 0]);
    assert_eq!(skills("100000"), [9, 0xa0, 0x86, 1, 0, 0]);
    assert_eq!(skills("\"4\""), [7, 4, 0], "quotes are skipped");
    assert_eq!(skills("(1"), [7, 1, 0], "an open parenthesis is dropped");
    assert_eq!(skills("1 = 2"), [7, 1, 0], "an unknown character ends the formula");
}

#[test]
fn formulas_that_do_not_compile_are_empty() {
    let links = Links::default();
    let skills = |text: &str| calc::compile(text.as_bytes(), CalcKind::Skills, &links);
    assert!(skills("").is_empty());
    assert!(skills(" ").is_empty());
    assert!(skills(")").is_empty());
    assert!(skills("1+").is_empty());
}

#[test]
fn formulas_keep_parameters_and_calls() {
    let links = calc_links();
    let skills = |text: &str| calc::compile(text.as_bytes(), CalcKind::Skills, &links);
    assert_eq!(skills("ln12"), [4, 0, 0]);
    assert_eq!(skills("ln12+1"), [4, 0, 7, 1, 16, 0]);
    assert_eq!(skills("min(1,2)"), [7, 1, 7, 2, 1, 0, 0]);
    assert_eq!(skills("skill('Fire Bolt'.ln12)"), [7, 0, 7, 0, 1, 3, 0], "a dotted name is a constant");
    assert_eq!(skills("sklvl(1,2,3)"), [7, 1, 7, 2, 7, 3, 1, 6, 0]);
    assert_eq!(skills("stat('strength'.base)"), [7, 0, 7, 1, 1, 5, 0]);
    let items = calc::compile(b"stat('strength'.mod)", CalcKind::Items, &links);
    assert_eq!(items, [7, 0, 7, 2, 1, 3, 0]);
    assert_eq!(calc::compile(b"other", CalcKind::Items, &links), [4, 0, 0], "an item name outside stat() is a parameter");
}

#[test]
fn formula_cells_append_bytecode() {
    let fields = &[
        Field::new("calc1", T::LinkerInt, 0, 0, L::Linker(Linker::SkillCode)),
        Field::new("calc2", T::LinkerInt, 0, 4, L::Linker(Linker::SkillCode)),
        Field::new("unnamed", T::LinkerInt, 0, 8, L::Linker(Linker::SkillCode)),
    ];
    let strings = no_strings;
    let mut ctx = Ctx::new(&strings);
    let sheet = Sheet::parse(&mut ctx, b"calc1\tcalc2\r\n2\t\r\n3+4\t1+\r\n").unwrap();
    let bytes = compile_sheet(&mut ctx, &sheet, fields, 12).unwrap();
    assert_eq!(&bytes[..12], &[0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    assert_eq!(&bytes[12..20], &[3, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
    assert_eq!(ctx.code.skills, [7, 2, 0, 7, 7, 0]);
    assert!(ctx.notes.iter().any(|n| n.note == Note::FormulaNotCompiled && n.at.value.as_deref() == Some("1+")));
}

fn cube_ctx<'a>(strings: &'a dyn Fn(&[u8]) -> u16) -> Ctx<'a> {
    let mut ctx = Ctx::new(strings);
    ctx.links.create(LinkId::ItemTypes);
    ctx.links.get_mut(LinkId::ItemTypes).unwrap().add_code(pad_code(b"weap")).unwrap();
    ctx.links.create(LinkId::Items);
    ctx.links.get_mut(LinkId::Items).unwrap().add_code(pad_code(b"hax")).unwrap();
    ctx.links.get_mut(LinkId::Items).unwrap().add_code(pad_code(b"r01")).unwrap();
    ctx.links.create(LinkId::UniqueItems);
    ctx.links.get_mut(LinkId::UniqueItems).unwrap().add_name(b"The Gnasher").unwrap();
    let mut unique = vec![1, 0, 0, 0];
    unique.extend_from_slice(&[0; 0x14c]);
    unique[4 + 0x28..4 + 0x2c].copy_from_slice(b"hax ");
    unique[4 + 0x34] = 7;
    ctx.bins.insert("uniqueitems".to_owned(), unique);
    ctx
}

fn cube_cell(ctx: &mut Ctx<'_>, linker: Linker, text: &str) -> Result<Vec<u8>, CompileError> {
    let mut rec = vec![0u8; 0x148];
    let at = CellAt { line: Some(2), column: Some("cell".to_owned()) };
    linker.call(ctx, Some(text.as_bytes()), &mut rec, 0, 0, &at)?;
    Ok(rec)
}

#[test]
fn recipe_inputs() {
    let strings = no_strings;
    let mut ctx = cube_ctx(&strings);
    let input = |rec: &[u8]| rec[0x14..0x1c].to_vec();
    let rec = cube_cell(&mut ctx, Linker::CubeInput, "\"weap,sock,qty=3\"").unwrap();
    assert_eq!(input(&rec), [2 | 8, 0, 0, 0, 0, 0, 0, 3]);
    let rec = cube_cell(&mut ctx, Linker::CubeInput, "any,uni,eth").unwrap();
    assert_eq!(input(&rec), [1 | 0x10, 0, 0xff, 0xff, 0, 0, 7, 0]);
    let rec = cube_cell(&mut ctx, Linker::CubeInput, "r01,bas,unknown,nru").unwrap();
    assert_eq!(input(&rec), [1, 1, 1, 0, 0, 0, 0, 0], "an unknown modifier ends the cell");
    let rec = cube_cell(&mut ctx, Linker::CubeInput, "The Gnasher").unwrap();
    assert_eq!(input(&rec), [0x41, 0, 0, 0, 1, 0, 7, 0]);
    let before = ctx.notes.len();
    cube_cell(&mut ctx, Linker::CubeInput, "nothing").unwrap();
    assert_eq!(ctx.notes[before].note, Note::UnresolvedName);
}

#[test]
fn native_cube_red_portal_parameters_are_unsigned_bytes() {
    let strings = no_strings;
    let mut native = Ctx::native(&strings);
    let mut classic = cube_ctx(&strings);
    let output = "Red Portal,lvl=137,qty=1";
    let row = cube_cell(&mut native, Linker::CubeOutput, output).unwrap();
    assert_eq!(&row[0x53..=0x55], &[1, 4, 137]);
    assert_eq!(cube_cell(&mut classic, Linker::CubeOutput, output).unwrap()[0x54], 0);
    for text in ["Red Portal,lvl=256", "Red Portal,lvl=137,qty=-1"] {
        let err = cube_cell(&mut native, Linker::CubeOutput, text).unwrap_err();
        assert_eq!(err.kind, ErrorKind::ValueOutOfRange { bytes: 1 });
    }
}

#[test]
fn recipe_outputs() {
    let strings = no_strings;
    let mut ctx = cube_ctx(&strings);
    let output = |rec: &[u8]| rec[0x4c..0x4c + 0x18].to_vec();
    let rec = cube_cell(&mut ctx, Linker::CubeOutput, "Cow Portal").unwrap();
    assert_eq!(output(&rec)[8], 1);
    let rec = cube_cell(&mut ctx, Linker::CubeOutput, "r01,qty=2,pre=5,pre=6,suf=7,sock=3,reg").unwrap();
    assert_eq!(
        output(&rec),
        [0x42, 0, 1, 0, 0, 0, 0, 3, 0xff, 0, 0, 0, 5, 0, 6, 0, 0, 0, 7, 0, 0, 0, 0, 0]
    );
    let rec = cube_cell(&mut ctx, Linker::CubeOutput, "The Gnasher,eth").unwrap();
    assert_eq!(output(&rec)[..12], [8 | 4, 0, 0, 0, 1, 0, 7, 0, 0xfc, 0, 0, 7]);
    assert_eq!(
        cube_cell(&mut ctx, Linker::CubeOutput, "r01,pre").unwrap_err().kind,
        ErrorKind::RecipeValueMissing
    );
}

#[test]
fn short_monster_skill_names_fall_back_to_sequences_on_a_missing_or_sequence_mode() {
    let mut ctx = Ctx::new(&no_strings);
    ctx.links.create(LinkId::MonMode);
    ctx.links.create(LinkId::MonSeq);
    let modes = ctx.links.get_mut(LinkId::MonMode).unwrap();
    for code in [b"DT", b"NU", b"WL", b"GH", b"A1", b"A2", b"BL", b"SC", b"S1", b"S2", b"S3", b"S4", b"DD", b"KB", b"SQ"] {
        modes.add_code(pad_code(code)).unwrap();
    }
    let sequences = ctx.links.get_mut(LinkId::MonSeq).unwrap();
    for name in [b"A1", b"SQ", b"J1"] {
        sequences.add_name(name).unwrap();
    }
    let at = CellAt { line: Some(2), column: None };
    let mut record = [0u8; 0x198];
    for (slot, (name, mode, sequence)) in [(b"A1", 4, -1i16), (b"SQ", 14, 1), (b"J1", 14, 2), (b"??", 14, -1)].into_iter().enumerate() {
        Linker::MonStatsSkill.call(&mut ctx, Some(name), &mut record, slot as u32, 0, &at).unwrap();
        assert_eq!(record[0x180 + slot], mode);
        let start = 0x188 + slot * 2;
        assert_eq!(record[start..start + 2], sequence.to_le_bytes());
    }
    assert_eq!(ctx.notes.len(), 1);
    assert_eq!(ctx.notes[0].note, Note::UnresolvedName);
}

#[test]
fn animation_components_and_placements() {
    let strings = no_strings;
    let mut ctx = Ctx::new(&strings);
    ctx.links.create(LinkId::CompCode);
    for code in [b"lit", b"med", b"hvy"] {
        ctx.links.get_mut(LinkId::CompCode).unwrap().add_code(pad_code(code)).unwrap();
    }
    let at = CellAt { line: Some(2), column: None };
    let mut rec = vec![0u8; 0x134];
    Linker::MonStats2Components.call(&mut ctx, Some(b"\"lit,hvy,xxxxx,med\""), &mut rec, 15, 0, &at).unwrap();
    assert_eq!(rec[0x15 + 15], 2);
    assert_eq!(&rec[0x26 + 15 * 12..0x26 + 15 * 12 + 3], &[0, 2, 0xff]);
    assert_eq!(rec[0x25], 1);

    ctx.links.create(LinkId::SuperUniques);
    ctx.links.create(LinkId::MonStats);
    ctx.links.create(LinkId::MonPlace);
    ctx.links.get_mut(LinkId::MonStats).unwrap().add_name(b"skeleton1").unwrap();
    ctx.links.get_mut(LinkId::MonStats).unwrap().add_name(b"zombie1").unwrap();
    let mut rec = vec![0u8; 4];
    Linker::MonPresetPlace.call(&mut ctx, Some(b"Zombie1"), &mut rec, 0, 0, &at).unwrap();
    assert_eq!(rec, [0, 1, 1, 0]);
}

#[test]
fn short_codes_kept_names_and_short_text() {
    let fields = &[
        Field::new("c1", T::Code1, 0, 0, L::Table(LinkId::Colors)),
        Field::new("c2", T::Code2, 0, 2, L::Table(LinkId::HitClass)),
        Field::new("name", T::NameI, 4, 4, L::Table(LinkId::MonAi)),
        Field::new("text", T::Ascii2, 2, 8, L::None),
        Field::new("calc", T::LinkerUnk, 0, 12, L::Linker(Linker::SkillCode)),
    ];
    let setup = |links: &mut Links| {
        for id in [LinkId::Colors, LinkId::HitClass, LinkId::MonAi] {
            links.create(id);
        }
    };
    let txt = "c1\tc2\tname\ttext\tcalc\r\nab\tcd\tZombie\txyz\t5\r\nab\tef\tZomb\tq\t\r\n";
    let (result, notes, links) = compile_with(txt, fields, 16, setup);
    let bytes = result.unwrap().1;
    assert_eq!(&bytes[..16], &[b'a', 0, b'c', b'd', b'Z', b'o', b'm', 0, b'x', b'y', 0, 0, 0, 0, 0, 0]);
    assert_eq!(&bytes[16..], &[b'a', 0, b'e', b'f', b'Z', b'o', b'm', 0, b'q', 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
    let names = links.get(LinkId::MonAi).unwrap();
    assert_eq!(names.records(), 2, "a repeated name still takes an index");
    assert_eq!(names.find_name(b"ZOM").unwrap(), 0);
    assert!(notes.iter().any(|n| n.note == Note::DuplicateName { link: LinkId::MonAi } && n.at.line == Some(3)));
    assert!(notes.iter().any(|n| n.note == Note::DuplicateCode { link: LinkId::Colors } && n.at.line == Some(3)));
}
