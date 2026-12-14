//! Native columns for the shared record readers. Keep their common offsets and store
//! extra groups in parallel tables with the same row numbers as the primary table.

mod extensions;
#[cfg(test)]
mod tests;

use std::sync::LazyLock;

use super::excel::{Field, FieldType as T, Link as L};
use super::fields;
use super::link::LinkId;
use super::linkers::Linker;

pub(super) use extensions::extension;

/// Leave the name-only passes alone. The shared playerclass and plrtype descriptors
/// already index every class code and token in file order, including the eighth class.
pub(super) fn layout(name: &str, fields: &'static [Field], stride: usize) -> (&'static [Field], usize) {
    if stride == 2 {
        return (fields, stride);
    }
    let native: &[Field] = match name {
        "experience" => return (&EXPERIENCE, 36),
        "charstats" => &CHARSTATS,
        "cubemain" => &CUBEMAIN,
        "skills" => &SKILLS,
        "missiles" => &MISSILES,
        "states" => &STATES,
        "itemstatcost" => &ITEMSTATCOST,
        "propertygroups" => &PROPERTY_GROUPS,
        "monstats" => &MONSTATS,
        "hireling" => &HIRELING,
        "levels" => &LEVELS,
        "objects" => &OBJECTS,
        "shrines" => &SHRINES,
        "difficultylevels" => &DIFFICULTY,
        "itemtypes" => &ITEMTYPES,
        "weapons" | "armor" | "misc" => &ITEMS,
        "uniqueitems" => &UNIQUEITEMS,
        "setitems" => &SETITEMS,
        "treasureclassex" => &TREASURECLASSEX,
        _ => fields,
    };
    (native, stride)
}

/// Remove obsolete columns as well as replaced ones. The compiler writes defaults
/// for missing columns after the row, which would otherwise overwrite reused slots.
fn revised(base: &[Field], removed: &[&str], added: &[Field]) -> Vec<Field> {
    base.iter()
        .filter(|f| !removed.contains(&f.name) && !added.iter().any(|a| a.name.eq_ignore_ascii_case(f.name)))
        .chain(added)
        .copied()
        .collect()
}

const fn byte(name: &'static str, at: u32) -> Field {
    Field::new(name, T::Char, 0, at, L::None)
}

const fn short(name: &'static str, at: u32) -> Field {
    Field::new(name, T::Short, 0, at, L::None)
}

const fn int(name: &'static str, at: u32) -> Field {
    Field::new(name, T::Int, 0, at, L::None)
}

const fn text(name: &'static str, at: u32, capacity: u32) -> Field {
    Field::new(name, T::Ascii, capacity - 1, at, L::None)
}

const fn string_id(name: &'static str, at: u32) -> Field {
    Field::new(name, T::KeyWord, 0, at, L::StringId)
}

const fn lookup(name: &'static str, at: u32, table: LinkId) -> Field {
    Field::new(name, T::NameShort, 0, at, L::Table(table))
}

const fn treasure(name: &'static str, at: u32) -> Field {
    lookup(name, at, LinkId::TreasureClasses)
}

const fn formula(name: &'static str, at: u32, linker: Linker) -> Field {
    Field::new(name, T::LinkerInt, 0, at, L::Linker(linker))
}

static EXPERIENCE: LazyLock<Vec<Field>> =
    LazyLock::new(|| revised(fields::EXPERIENCE, &[], &[int("Warlock", 0x1c), int("ExpRatio", 0x20)]));

// Bool writes a full byte only for a populated cell. An empty item-level
// column must preserve the destination read from a Red Portal output.
static CUBEMAIN: LazyLock<Vec<Field>> = LazyLock::new(|| {
    let mut fields = fields::CUBEMAIN.to_vec();
    for field in &mut fields {
        if matches!(field.name, "lvl" | "b lvl" | "c lvl") {
            field.ty = T::Bool;
        }
    }
    fields
});

static CHARSTATS: LazyLock<Vec<Field>> = LazyLock::new(|| {
    revised(
        fields::CHARSTATS,
        &["PercentStr", "PercentDex", "PercentVit", "PercentInt"],
        &[
            byte("SkillsPerLevel", 0x36),
            byte("LightRadius", 0x37),
            byte("HealthPotionPercent", 0x38),
            byte("ManaPotionPercent", 0x39),
            byte("MinimumCastingDelay", 0x3b),
            Field::new("TwoHandedOffHandRestrictItemType", T::CodeShort, 0, 0x4a, L::Table(LinkId::ItemTypes)),
            byte("TwoHandedDamageAsOneHanded", 0x51),
            byte("item1quality", 0x62),
            byte("item2quality", 0x6a),
            byte("item3quality", 0x72),
            byte("item4quality", 0x7a),
            byte("item5quality", 0x82),
            byte("item6quality", 0x8a),
            byte("item7quality", 0x92),
            byte("item8quality", 0x9a),
            byte("item9quality", 0xa2),
            byte("item10quality", 0xaa),
        ],
    )
});

static SKILLS: LazyLock<Vec<Field>> = LazyLock::new(|| {
    revised(
        fields::SKILLS,
        &["delay", "auratgtevent", "auratgteventfunc", "passiveevent", "passiveeventfunc", "general"],
        &[
            byte("prgchargesconsumed", 0x45),
            formula("localdelay", 0x190, Linker::SkillCode),
            formula("globaldelay", 0xb8, Linker::SkillCode),
            lookup("auraevent4", 0x90, LinkId::Events),
            short("auraeventfunc4", 0x92),
        ],
    )
});

static MISSILES: LazyLock<Vec<Field>> = LazyLock::new(|| {
    revised(
        fields::MISSILES,
        &["LevRange", "SpecialSetup", "Qty"],
        &[
            // The range expression occupies both former range words.
            formula("Range", 0x96, Linker::MissileCalc),
            formula("Radius", 0x190, Linker::MissileCalc),
            byte("CollisionOverlap", 0x18e),
            byte("MissileWeaponVFX", 0x18f),
            lookup("OnDiedSound", 0x198, LinkId::Sounds),
        ],
    )
});

static STATES: LazyLock<Vec<Field>> = LazyLock::new(|| {
    revised(
        fields::STATES,
        &["blue"],
        &[
            Field::new("hidedead", T::Bit, 40, 0x10, L::None),
            Field::new("canstack", T::Bit, 41, 0x10, L::None),
            Field::new("sunderfull", T::Bit, 42, 0x10, L::None),
            Field::new("sunder-res-reduce", T::Bit, 43, 0x10, L::None),
            byte("vfxweaponstate", 0x25),
        ],
    )
});

static ITEMSTATCOST: LazyLock<Vec<Field>> =
    LazyLock::new(|| revised(fields::ITEMSTATCOST, &["divide", "itemspecific"], &[byte("advdisplay", 0x31)]));

static MONSTATS: LazyLock<Vec<Field>> = LazyLock::new(|| {
    revised(
        fields::MONSTATS,
        &[
            "NoShldBlock",
            "TreasureClass1", "TreasureClass2", "TreasureClass3", "TreasureClass4",
            "TreasureClass1(N)", "TreasureClass2(N)", "TreasureClass3(N)", "TreasureClass4(N)",
            "TreasureClass1(H)", "TreasureClass2(H)", "TreasureClass3(H)", "TreasureClass4(H)",
        ],
        &[
            // Both nonzero override modes must be distinguishable.
            byte("ShieldBlockOverride", 0x25),
            treasure("TreasureClass", 0x86),
            treasure("TreasureClassChamp", 0x88),
            treasure("TreasureClassUnique", 0x8a),
            treasure("TreasureClassQuest", 0x8c),
            treasure("TreasureClass(N)", 0x8e),
            treasure("TreasureClassChamp(N)", 0x90),
            treasure("TreasureClassUnique(N)", 0x92),
            treasure("TreasureClassQuest(N)", 0x94),
            treasure("TreasureClass(H)", 0x96),
            treasure("TreasureClassChamp(H)", 0x98),
            treasure("TreasureClassUnique(H)", 0x9a),
            treasure("TreasureClassQuest(H)", 0x9c),
        ],
    )
});

static HIRELING: LazyLock<Vec<Field>> = LazyLock::new(|| {
    revised(
        fields::HIRELING,
        &["share", "resist", "resist/lvl", "head", "torso", "weapon", "shield"],
        &[
            int("ResistFire", 0x5c),
            int("ResistFire/Lvl", 0x60),
            short("ResistCold", 0x68),
            short("ResistCold/Lvl", 0x6a),
            short("ResistLightning", 0x6c),
            short("ResistLightning/Lvl", 0x6e),
            short("ResistPoison", 0x70),
            short("ResistPoison/Lvl", 0x72),
            Field::new("equivalentcharclass", T::CodeChar, 0, 0x74, L::Table(LinkId::PlayerClass)),
            byte("HiringMaxLevelDifference", 0x75),
            short("resurrectcostmultiplier", 0x76),
            short("resurrectcostdivisor", 0x116),
            int("resurrectcostmax", 0x4c),
            string_id("HireDesc", 0x114),
        ],
    )
});

static LEVELS: LazyLock<Vec<Field>> = LazyLock::new(|| {
    revised(
        fields::LEVELS,
        &["MonLvl1", "MonLvl2", "MonLvl3", "MonLvl1Ex", "MonLvl2Ex", "MonLvl3Ex", "EntryFile", "IsInside"],
        &[
            short("MonLvl", 0x10),
            short("MonLvl(N)", 0x12),
            short("MonLvl(H)", 0x14),
            short("MonLvlEx", 0x16),
            short("MonLvlEx(N)", 0x18),
            short("MonLvlEx(H)", 0x1a),
            text("LevelEntry", 0x145, 40),
            text("LevelGroup", 0x16d, 64),
            byte("PreventTownPortal", 0x1ad),
            int("CompletionTotalRoomsOverride", 0x1b0),
        ],
    )
});

static OBJECTS: LazyLock<Vec<Field>> =
    LazyLock::new(|| revised(fields::OBJECTS, &["SpawnMax"], &[text("Token", 0xc0, 4), text("Class", 0x40, 64)]));

pub(super) const OBJPRESET: &[Field] = &[
    int("Index", 0),
    int("Act", 4),
    Field::new("ObjectClass", T::NameInt, 0, 8, L::Table(LinkId::Objects)),
];

static SHRINES: LazyLock<Vec<Field>> = LazyLock::new(|| {
    revised(fields::SHRINES, &["view name", "niftyphrase"], &[text("StringName", 0x12, 32), text("StringPhrase", 0x32, 128)])
});

static DIFFICULTY: LazyLock<Vec<Field>> = LazyLock::new(|| {
    revised(
        fields::DIFFICULTYLEVELS,
        &["UberCodeOddsNormal", "UberCodeOddsGood", "UltraCodeOddsNormal", "UltraCodeOddsGood", "HireableBossDamagePercent"],
        &[
            int("ResistPenaltyNonExpansion", 8),
            int("ResistFloor", 0xc),
            int("MercenaryDamagePercentVSBoss", 0x38),
        ],
    )
});

/// Group names follow ordinary properties in the same lookup. A group's parameter
/// bounds are integers, even for properties which normally accept skill names.
static PROPERTY_GROUPS: LazyLock<Vec<Field>> = LazyLock::new(|| {
    let mut fields = vec![
        Field::new("code", T::NameIInt, 0, 0, L::Table(LinkId::Properties)),
        int("PickMode", 4),
    ];
    macro_rules! slot {
        ($n:literal) => {{
            let at = 8 + ($n - 1) * 24;
            fields.extend([
                Field::new(concat!("Prop", $n), T::NameInt, 0, at, L::Table(LinkId::Properties)),
                int(concat!("ParMin", $n), at + 4),
                int(concat!("ParMax", $n), at + 8),
                int(concat!("ModMin", $n), at + 12),
                int(concat!("ModMax", $n), at + 16),
                int(concat!("Chance", $n), at + 20),
            ]);
        }};
    }
    slot!(1);
    slot!(2);
    slot!(3);
    slot!(4);
    slot!(5);
    slot!(6);
    slot!(7);
    slot!(8);
    fields
});

static ITEMTYPES: LazyLock<Vec<Field>> = LazyLock::new(|| {
    revised(
        fields::ITEMTYPES,
        &["charm", "gem", "costformula", "maxsock1", "maxsock25", "maxsock40"],
        &[
            byte("MaxSocketsLevelThreshold1", 0x17),
            byte("MaxSocketsLevelThreshold2", 0x18),
            byte("MaxSockets1", 0x1a),
            byte("MaxSockets2", 0x1b),
            byte("MaxSockets3", 0x1c),
            byte("Restricted", 0x20),
        ],
    )
});

static ITEMS: LazyLock<Vec<Field>> = LazyLock::new(|| {
    revised(
        fields::ITEMS,
        &[
            "HraltiMin", "HraltiMax", "HraltiMagicMin", "HraltiMagicMax", "HraltiMagicLvl",
            "DrehyaMin", "DrehyaMax", "DrehyaMagicMin", "DrehyaMagicMax", "DrehyaMagicLvl",
        ],
        &[
            byte("HratliMin", 0x14c),
            byte("HratliMax", 0x15d),
            byte("HratliMagicMin", 0x16e),
            byte("HratliMagicMax", 0x17f),
            byte("HratliMagicLvl", 0x190),
            byte("AnyaMin", 0x156),
            byte("AnyaMax", 0x167),
            byte("AnyaMagicMin", 0x178),
            byte("AnyaMagicMax", 0x189),
            byte("AnyaMagicLvl", 0x19a),
            // Leave level and damage at their original offsets next to the old byte.
            short("rarity", 0x1a6),
        ],
    )
});

static UNIQUEITEMS: LazyLock<Vec<Field>> = LazyLock::new(|| {
    revised(
        fields::UNIQUEITEMS,
        &["enabled", "ladder"],
        &[Field::new("spawnable", T::Bit, 0, 0x2c, L::None), short("carry1", 0x32)],
    )
});

static SETITEMS: LazyLock<Vec<Field>> = LazyLock::new(|| revised(fields::SETITEMS, &[], &[byte("spawnable", 0x24)]));

// The full key lives in the extension and the name lookup. Terminate the short
// display name within its own slot so a long key cannot write into Picks.
static TREASURECLASSEX: LazyLock<Vec<Field>> =
    LazyLock::new(|| revised(fields::TREASURECLASSEX, &[], &[text("Treasure Class", 0, 32)]));
