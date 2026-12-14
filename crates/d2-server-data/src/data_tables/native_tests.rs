//! Native bank tests using synthetic text only.

use super::excel::{Field, FieldType as T, Link as L, Sheet, compile_sheet};
use super::{Ctx, ErrorKind, LinkId, Note, compile_native};

fn strings(key: &[u8]) -> u16 {
    if key == b"label" { 44000 } else { 0 }
}

#[test]
fn native_wide_headers_and_defaults_leave_classic_limits_intact() {
    for (columns, defaults) in [(322, 6), (273, 13)] {
        let txt = format!("{}last\r\n{}77\r\n", "ignored\t".repeat(columns - 1), "\t".repeat(columns - 1));
        let mut fields = vec![Field::new("absent", T::Char, 0, 0, L::None); defaults];
        fields.push(Field::new("last", T::Char, 0, 1, L::None));
        let mut native = Ctx::native(&strings);
        let sheet = Sheet::parse(&mut native, txt.as_bytes()).unwrap();
        assert_eq!(compile_sheet(&mut native, &sheet, &fields, 2).unwrap(), [0, 77]);
        let mut classic = Ctx::new(&strings);
        let error = Sheet::parse(&mut classic, txt.as_bytes())
            .and_then(|sheet| compile_sheet(&mut classic, &sheet, &fields, 2))
            .unwrap_err();
        if columns == 322 {
            assert_eq!(error.kind, ErrorKind::TooManyColumns { count: columns });
        } else {
            assert_eq!(error.kind, ErrorKind::TooManyFields { count: columns + defaults });
        }
    }
}

#[test]
fn native_rejects_unrepresentable_maps_buffers_and_values() {
    let mut ctx = Ctx::native(&strings);
    let huge = format!("{}x\r\n1\r\n", "\t".repeat(0x7fff));
    assert!(matches!(
        Sheet::parse(&mut ctx, huge.as_bytes()),
        Err(error) if matches!(error.kind, ErrorKind::NativeMapCapacity { .. })
    ));
    let sheet = Sheet::parse(&mut ctx, b"number\r\n999\r\n").unwrap();
    assert!(matches!(
        compile_sheet(&mut ctx, &sheet, &[], usize::MAX),
        Err(error) if matches!(error.kind, ErrorKind::TableCapacity { .. })
    ));
    let fields = [Field::new("number", T::Char, 0, 0, L::None)];
    let error = compile_sheet(&mut ctx, &sheet, &fields, 1).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ValueOutOfRange { bytes: 1 });
    assert_eq!(error.at.line, Some(2));
    assert_eq!(error.at.column.as_deref(), Some("number"));
    assert_eq!(error.at.value.as_deref(), Some("999"));
    let mut classic = Ctx::new(&strings);
    assert_eq!(compile_sheet(&mut classic, &sheet, &fields, 1).unwrap(), [999u16 as u8]);
    assert_eq!(classic.notes[0].note, Note::ValueOutOfRange { bytes: 1 });
}

#[test]
fn native_lookup_ids_follow_rows_except_for_sequence_frames() {
    let mut ctx = Ctx::native(&strings);
    let sheet = Sheet::parse(&mut ctx, b"key\r\nfirst\r\nExpansion\r\nfirst\r\n\r\nlast\r\n").unwrap();
    for (id, expected) in [(LinkId::Skills, [0, 1, 2, 3]), (LinkId::MonSeq, [0, 0, 1, 2])] {
        ctx.links.create(id);
        let fields = [Field::new("key", T::NameIWord, 0, 0, L::Table(id))];
        let rows = compile_sheet(&mut ctx, &sheet, &fields, 2).unwrap();
        assert_eq!(rows.into_iter().step_by(2).collect::<Vec<_>>(), expected);
    }
}

#[test]
fn native_names_and_keys_use_the_entire_cell_and_no_classic_fallback() {
    let mut ctx = Ctx::native(&strings);
    let id = LinkId::ItemStatCost;
    ctx.links.create(id);
    let a = "a".repeat(31);
    let txt = format!("stat\tref\ttext\r\n{a}1\t{a}2\tlabel\r\n{a}2\t{a}1\tmissing\r\n");
    let sheet = Sheet::parse(&mut ctx, txt.as_bytes()).unwrap();
    let fields = [
        Field::new("stat", T::NameIWord, 0, 0, L::Table(id)),
        Field::new("ref", T::NameShort, 0, 2, L::Table(id)),
        Field::new("text", T::KeyWord, 0, 4, L::StringId),
    ];
    let bytes = compile_sheet(&mut ctx, &sheet, &fields, 6).unwrap();
    let words: Vec<_> = bytes.chunks_exact(2).map(|w| u16::from_le_bytes([w[0], w[1]])).collect();
    assert_eq!(words, [0, 1, 44000, 1, 0, 0]);
}

#[test]
fn native_bank_reads_only_top_level_text_and_links_full_treasure_class_names() {
    let shared = "a".repeat(31);
    let mut source = |file: &str| {
        assert!(file.ends_with(".txt") && !file.contains(['/', '\\']), "{file}");
        let txt = match file {
            "hiredesc.txt" | "arena.txt" | "chartemplate.txt" | "uniquetitle.txt" | "monitempercent.txt" => {
                panic!("unexpected native input {file}")
            }
            "treasureclassex.txt" => format!("Treasure Class\r\n{shared}1\r\n{shared}2\r\n"),
            "monstats.txt" => format!("Id\tTreasureClass\r\nfirst\t{shared}1\r\nsecond\t{shared}2\r\n"),
            _ => "*comment\r\nrow\r\n".to_owned(),
        };
        Some(txt.into_bytes())
    };
    let compiled = compile_native(&mut source, &strings);
    assert_eq!(compiled.error, None);
    assert_eq!(&compiled.bins["monstats_ext.bin"][..4], &2u32.to_le_bytes());
    assert_eq!(&compiled.bins["treasureclassex_ext.bin"][..4], &2u32.to_le_bytes());
    // The empty class is index zero. Neither long name may alias the other.
    let rows = &compiled.bins["monstats.bin"][4..];
    assert_eq!(&rows[0x86..0x88], &1u16.to_le_bytes());
    assert_eq!(&rows[0x1a8 + 0x86..0x1a8 + 0x88], &2u16.to_le_bytes());
    assert!(!compiled.notes.iter().any(|d| d.note == Note::UnresolvedLookup { link: LinkId::TreasureClasses }));
}
