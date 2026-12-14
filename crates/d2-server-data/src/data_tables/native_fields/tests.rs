//! Synthetic native sheets exercise the actual mapping and default writes.

use super::super::{CompiledTables, compile_native};

fn compile(source: impl Fn(&str) -> &'static str) -> CompiledTables {
    let mut read = |file: &str| {
        let txt = source(file);
        Some(if txt.is_empty() { b"*comment\r\nrow\r\n".to_vec() } else { txt.as_bytes().to_vec() })
    };
    let tables = compile_native(&mut read, &|key| if key == b"hire_label" { 49001 } else { 0 });
    assert_eq!(tables.error, None);
    tables
}

fn word(row: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(row[offset..offset + 2].try_into().unwrap())
}

fn number(row: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes(row[offset..offset + 4].try_into().unwrap())
}

#[test]
fn eighth_class_and_extended_skill_slots_follow_the_sheet() {
    let tables = compile(|file| match file {
        "playerclass.txt" => "Code\r\na\r\nb\r\nc\r\nd\r\ne\r\nExpansion\r\nf\r\ng\r\nwar\r\n",
        "plrtype.txt" => "Token\r\na\r\nb\r\nc\r\nd\r\ne\r\nExpansion\r\nf\r\ng\r\nWK\r\n",
        "experience.txt" => "Assassin\tWarlock\tExpRatio\r\n111\t222\t333\r\n",
        "itemstatcost.txt" => "Stat\r\nfirst\r\nsecond\r\n",
        "skills.txt" => concat!(
            "skill\tcharclass\tlocaldelay\tglobaldelay\tParam9\tParam20\tcalc10\tpassivestat14\tpassivecalc14\tprgchargesconsumed\r\n",
            "example\twar\t11\t12\t-81\t323\t13\tsecond\t14\t2\r\n",
        ),
        _ => "",
    });
    let bins = tables.bins;
    assert_eq!(&bins["plrtype.bin"][4 + 7 * 0x34 + 0x20..][..4], b"WK  ");
    let exp = &bins["experience.bin"][4..];
    assert_eq!(exp.len(), 36);
    assert_eq!([number(exp, 24), number(exp, 28), number(exp, 32)], [111, 222, 333]);
    let skill = &bins["skills.bin"][4..];
    assert_eq!(skill[0xc], 7);
    assert_eq!(skill[0x45], 2);
    let ext = &bins["skills_ext.bin"][4..];
    assert_eq!(ext.len(), 0x90);
    assert_eq!([number(ext, 0), number(ext, 0x2c)], [-81, 323]);
    assert_eq!(word(ext, 0x58), 1);
    let offsets = [number(skill, 0x190), number(skill, 0xb8), number(ext, 0x44), number(ext, 0x7c)];
    for (offset, value) in offsets.into_iter().zip([11, 12, 13, 14]) {
        assert_eq!(&bins["skillscode.bin"][offset as usize..][..3], &[7, value, 0]);
    }
}

#[test]
fn native_missile_source_skill_and_extended_parameter_lookups() {
    let tables = compile(|file| match file {
        "skillcalc.txt" => "code\r\nlvl\r\npa20\r\n",
        "skills.txt" => "skill\tcalc10\r\nfirst\tskill('second'.pa20)\r\nsecond\t\r\n",
        "missiles.txt" => "Missile\tRange\tRadius\r\nexample\tskill('second'.pa20)\tsksrc('second'.lvl)\r\n",
        _ => "",
    });
    let bins = tables.bins;
    let skill = &bins["skills_ext.bin"][4..];
    let missile = &bins["missiles.bin"][4..];
    let skill_code = &bins["skillscode.bin"];
    let miss_code = &bins["misscode.bin"];
    assert_eq!(&skill_code[number(skill, 0x44) as usize..][..7], &[7, 1, 7, 1, 1, 3, 0]);
    assert_eq!(&miss_code[number(missile, 0x96) as usize..][..7], &[7, 1, 7, 1, 1, 3, 0]);
    assert_eq!(&miss_code[number(missile, 0x190) as usize..][..7], &[7, 1, 7, 0, 1, 3, 0]);
}

#[test]
fn loot_and_monster_records_keep_difficulty_and_condition_columns() {
    let tables = compile(|file| match file {
        "treasureclassex.txt" => concat!(
            "Treasure Class\tPicks\tConditionCalc\tQuestFlagEx\r\n",
            "a-long-class-name-that-crosses-the-slot\t-2\tpredicate\t71\r\n",
            "other\t3\t\t0\r\n",
        ),
        "monstats.txt" => concat!(
            "Id\tShieldBlockOverride\tTreasureClass\tTreasureClassChamp(N)\tTreasureClassUnique(H)\t",
            "TreasureClassQuest(H)\tTreasureClassHerald(H)\r\n",
            "test\t2\tother\ta-long-class-name-that-crosses-the-slot\tother\tother\tother\r\n",
        ),
        "levels.txt" => "MonLvl\tMonLvl(N)\tMonLvl(H)\tMonLvlEx\tMonLvlEx(N)\tMonLvlEx(H)\r\n1\t2\t3\t4\t5\t6\r\n",
        "superuniques.txt" => "TC(N) Desecrated\r\nother\r\n",
        _ => "",
    });
    let bins = tables.bins;
    assert_eq!(number(&bins["treasureclassex.bin"][4..], 0x20), -2);
    let rules = &bins["treasureclassex_ext.bin"][4..];
    assert_eq!(rules.len(), 2 * 0x154);
    assert!(rules.starts_with(b"a-long-class-name-that-crosses-the-slot\0"));
    assert!(rules[0x40..].starts_with(b"predicate\0"));
    assert_eq!(number(rules, 0x150), 71);
    let monster = &bins["monstats.bin"][4..];
    assert_eq!(monster[0x25], 2);
    assert_eq!([0x86, 0x90, 0x9a, 0x9c].map(|at| word(monster, at)), [2, 1, 2, 2]);
    assert_eq!(word(&bins["monstats_ext.bin"][4..], 0x16), 2);
    assert_eq!(word(&bins["superuniques_ext.bin"][4..], 2), 2);
    let levels = &bins["levels.bin"][4..];
    assert_eq!([0x10, 0x12, 0x14, 0x16, 0x18, 0x1a].map(|at| word(levels, at)), [1, 2, 3, 4, 5, 6]);
}

#[test]
fn native_widths_and_string_keys_survive_defaulted_neighbors() {
    let tables = compile(|file| match file {
        "hireling.txt" => concat!(
            "ResistFire\tResistCold\tResistLightning\tResistPoison\tResistPoison/Lvl\tHireDesc\r\n",
            "15\t16\t17\t18\t19\thire_label\r\n",
        ),
        "objects.txt" => "Token\tSelectable0\r\nTT1\t7\r\n",
        "misc.txt" => "rarity\tlevel\tHratliMin\tAnyaMagicLvl\r\n1000\t22\t3\t4\r\n",
        "itemtypes.txt" => "MaxSockets1\tMaxSockets2\tMaxSockets3\r\n1\t2\t3\r\n",
        "uniqueitems.txt" => "spawnable\tcarry1\tDropConditionCalc\r\n1\t2001\trule\r\n",
        "missiles.txt" => "Range\tRadius\tVel\r\n3+5\t7\t21\r\n",
        _ => "",
    });
    let bins = tables.bins;
    let hireling = &bins["hireling.bin"][4..];
    assert_eq!(number(hireling, 0x5c), 15);
    assert_eq!([0x68, 0x6c, 0x70, 0x72, 0x114].map(|at| word(hireling, at)), [16, 17, 18, 19, 49001]);
    assert_eq!(&bins["objects.bin"][4 + 0xc0..][..5], b"TT1\0\x07");
    let misc = &bins["misc.bin"][4..];
    assert_eq!(word(misc, 0x1a6), 1000);
    assert_eq!([misc[0xfd], misc[0x14c], misc[0x19a]], [22, 3, 4]);
    assert_eq!(&bins["itemtypes.bin"][4 + 0x1a..][..3], &[1, 2, 3]);
    let unique = &bins["uniqueitems.bin"][4..];
    assert_eq!(unique[0x2c] & 1, 1);
    assert_eq!(word(unique, 0x32), 2001);
    assert!(bins["uniqueitems_ext.bin"][4..].starts_with(b"rule\0"));
    let missile = &bins["missiles.bin"][4..];
    assert_eq!(missile[0x9a], 21);
    for (at, value) in [(0x96, 8), (0x190, 7)] {
        assert_eq!(&bins["misscode.bin"][number(missile, at) as usize..][..3], &[7, value, 0]);
    }
}
