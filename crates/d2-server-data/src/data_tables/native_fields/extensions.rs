//! Companion fields use the source sheet's row order. Only consume existing
//! lookups here, since inserting a second time would change later row IDs.

use super::{Field, L, LinkId, Linker, T, byte, formula, int, lookup, short, string_id, text, treasure};

pub(crate) fn extension(name: &str, stride: usize) -> Option<(&'static str, &'static [Field], usize)> {
    if stride == 2 {
        return None;
    }
    Some(match name {
        "skills" => ("skills_ext", SKILLS, 0x90),
        "skilldesc" => ("skilldesc_ext", SKILLDESC, 0x14),
        "missiles" => ("missiles_ext", MISSILES, 0x208),
        "monstats" => ("monstats_ext", MONSTATS, 0x20),
        "superuniques" => ("superuniques_ext", SUPERUNIQUES, 6),
        "treasureclassex" => ("treasureclassex_ext", TREASURECLASSEX, 0x154),
        "uniqueitems" => ("uniqueitems_ext", DROP_RULES, 0x118),
        "setitems" => ("setitems_ext", DROP_RULES, 0x118),
        "armor" => ("armor_ext", ITEMS, 0x210),
        "weapons" => ("weapons_ext", ITEMS, 0x210),
        "misc" => ("misc_ext", ITEMS, 0x210),
        "magicprefix" => ("magicprefix_ext", AFFIX_TYPES, 16),
        "magicsuffix" => ("magicsuffix_ext", AFFIX_TYPES, 16),
        "runes" => ("runes_ext", RUNES, 12),
        "cubemain" => ("cubemain_ext", SEASONS, 8),
        "difficultylevels" => ("difficultylevels_ext", DIFFICULTY, 0x34),
        _ => return None,
    })
}

const SKILLS: &[Field] = &[
    int("Param9", 0),
    int("Param10", 4),
    int("Param11", 8),
    int("Param12", 0xc),
    int("Param13", 0x10),
    int("Param14", 0x14),
    int("Param15", 0x18),
    int("Param16", 0x1c),
    int("Param17", 0x20),
    int("Param18", 0x24),
    int("Param19", 0x28),
    int("Param20", 0x2c),
    formula("calc5", 0x30, Linker::SkillCode),
    formula("calc6", 0x34, Linker::SkillCode),
    formula("calc7", 0x38, Linker::SkillCode),
    formula("calc8", 0x3c, Linker::SkillCode),
    formula("calc9", 0x40, Linker::SkillCode),
    formula("calc10", 0x44, Linker::SkillCode),
    lookup("passivestat6", 0x48, LinkId::ItemStatCost),
    lookup("passivestat7", 0x4a, LinkId::ItemStatCost),
    lookup("passivestat8", 0x4c, LinkId::ItemStatCost),
    lookup("passivestat9", 0x4e, LinkId::ItemStatCost),
    lookup("passivestat10", 0x50, LinkId::ItemStatCost),
    lookup("passivestat11", 0x52, LinkId::ItemStatCost),
    lookup("passivestat12", 0x54, LinkId::ItemStatCost),
    lookup("passivestat13", 0x56, LinkId::ItemStatCost),
    lookup("passivestat14", 0x58, LinkId::ItemStatCost),
    formula("passivecalc6", 0x5c, Linker::SkillCode),
    formula("passivecalc7", 0x60, Linker::SkillCode),
    formula("passivecalc8", 0x64, Linker::SkillCode),
    formula("passivecalc9", 0x68, Linker::SkillCode),
    formula("passivecalc10", 0x6c, Linker::SkillCode),
    formula("passivecalc11", 0x70, Linker::SkillCode),
    formula("passivecalc12", 0x74, Linker::SkillCode),
    formula("passivecalc13", 0x78, Linker::SkillCode),
    formula("passivecalc14", 0x7c, Linker::SkillCode),
    short("srvstopfunc", 0x80),
    short("cltstopfunc", 0x82),
    byte("passivereqweaponcount", 0x84),
    byte("prgchargestocast", 0x85),
    byte("prgchargesconsumed", 0x86),
    byte("ItemUseRestrict", 0x87),
    byte("requirespettype", 0x88),
    byte("requiresweapon", 0x89),
    byte("rightskill", 0x8a),
    byte("alwayshit", 0x8b),
    byte("periodicClearAura", 0x8c),
    byte("KeepCursorStateOnKill", 0x8d),
    byte("ContinueCastUnselected", 0x8e),
    Field::new("ClearSelectedOnHold", T::Bit, 0, 0x8f, L::None),
    Field::new("useServerMissilesOnRemoteClients", T::Bit, 1, 0x8f, L::None),
];

const SKILLDESC: &[Field] = &[
    short("hireableiconcel", 0),
    byte("dsc2line5", 2),
    byte("item proc descline count", 3),
    string_id("dsc2texta5", 4),
    string_id("dsc2textb5", 6),
    string_id("item proc text", 8),
    formula("dsc2calca5", 0xc, Linker::SkillDescCode),
    formula("dsc2calcb5", 0x10, Linker::SkillDescCode),
];

// Retain the source expressions alongside the main record's bytecode offsets.
// The two mode columns also have values other than the boolean flags in the prefix.
const MISSILES: &[Field] = &[
    text("Range", 0, 256),
    text("Radius", 0x100, 256),
    byte("Explosion", 0x200),
    byte("NoMultiShot", 0x201),
];

const MONSTATS: &[Field] = &[
    treasure("TreasureClassDesecrated", 0),
    treasure("TreasureClassDesecratedChamp", 2),
    treasure("TreasureClassDesecratedUnique", 4),
    treasure("TreasureClassHerald", 6),
    treasure("TreasureClassDesecrated(N)", 8),
    treasure("TreasureClassDesecratedChamp(N)", 0xa),
    treasure("TreasureClassDesecratedUnique(N)", 0xc),
    treasure("TreasureClassHerald(N)", 0xe),
    treasure("TreasureClassDesecrated(H)", 0x10),
    treasure("TreasureClassDesecratedChamp(H)", 0x12),
    treasure("TreasureClassDesecratedUnique(H)", 0x14),
    treasure("TreasureClassHerald(H)", 0x16),
    byte("CannotDesecrate", 0x18),
    byte("CannotHerald", 0x19),
    byte("nopreventmonsterheal", 0x1a),
    byte("canNotUseTwoHandedItems", 0x1b),
    Field::new("rightArmItemType", T::CodeShort, 0, 0x1c, L::Table(LinkId::ItemTypes)),
    Field::new("leftArmItemType", T::CodeShort, 0, 0x1e, L::Table(LinkId::ItemTypes)),
];

const SUPERUNIQUES: &[Field] = &[
    treasure("TC Desecrated", 0),
    treasure("TC(N) Desecrated", 2),
    treasure("TC(H) Desecrated", 4),
];

// Drop and usage predicates have a different evaluation context from item
// property formulas. Preserve the expression, including any surrounding quotes.
const TREASURECLASSEX: &[Field] = &[
    text("Treasure Class", 0, 64),
    text("ConditionCalc", 0x40, 256),
    int("firstLadderSeason", 0x140),
    int("lastLadderSeason", 0x144),
    int("noAlwaysSpawn", 0x148),
    int("QuestFlag", 0x14c),
    int("QuestFlagEx", 0x150),
];

const DROP_RULES: &[Field] = &[
    text("DropConditionCalc", 0, 256),
    int("firstLadderSeason", 0x100),
    int("lastLadderSeason", 0x104),
    int("disabled", 0x108),
    int("disableChronicle", 0x10c),
    int("diablocloneweight", 0x110),
];

const ITEMS: &[Field] = &[
    text("DropConditionCalc", 0, 256),
    text("UsageConditionCalc", 0x100, 256),
    int("diablocloneweight", 0x200),
    byte("ShowLevel", 0x204),
    byte("AdvancedStashStackable", 0x205),
    byte("EventItem", 0x206),
    byte("spelldesccolor", 0x207),
    string_id("spelldescstr2", 0x208),
];

// Item type lookups use four-byte codes. Also keep the longer spellings from
// the two affix columns that contain them.
const AFFIX_TYPES: &[Field] = &[text("itype1", 0, 8), text("itype2", 8, 8)];

const SEASONS: &[Field] = &[int("firstLadderSeason", 0), int("lastLadderSeason", 4)];

const RUNES: &[Field] = &[
    SEASONS[0],
    SEASONS[1],
    byte("disallowCraftingInLadder", 8),
    byte("disallowCraftingInNonLadder", 9),
];

const DIFFICULTY: &[Field] = &[
    int("PlayerDamagePercentVSPlayer", 0),
    int("PlayerDamagePercentVSMercenary", 4),
    int("PlayerDamagePercentVSPrimeEvil", 8),
    int("PlayerHitReactBufferVSPlayer", 0xc),
    int("PlayerHitReactBufferVSMonster", 0x10),
    int("MercenaryDamagePercentVSPlayer", 0x14),
    int("MercenaryDamagePercentVSMercenary", 0x18),
    int("MercenaryMaxStunLength", 0x1c),
    int("PrimeEvilDamagePercentVSPlayer", 0x20),
    int("PrimeEvilDamagePercentVSMercenary", 0x24),
    int("PrimeEvilDamagePercentVSPet", 0x28),
    int("PetDamagePercentVSPlayer", 0x2c),
    int("MonsterFireEnchantExplosionDamagePercent", 0x30),
];
