//! Decode combat data for characters, equipment, skills, missiles and difficulty. Missile, class
//! and difficulty records occupy 0x1A4, 0xC4 and 0x58 bytes respectively.

use std::io;

use crate::item::tables::{ItemTables, i16_at, i32_at, u16_at, u32_at};
use crate::monster::tables::{AnimData, AnimRecord};
use crate::player_classes::PlayerClasses;
use crate::preset_resources::table_records;

use super::{Arms, ClassLevel, CombatRules, Equipped, MAIN_PASSIVE_SLOTS, MissileRow, SkillRow, WEAPON_CLASSES, WeaponProfile};

pub(crate) const MISSILES_MEMBER: &str = r"data\global\excel\missiles.bin";
pub(crate) const MISSILES_STRIDE: usize = 0x1A4;
pub(crate) const CHARSTATS_STRIDE: usize = 0xC4;
pub(crate) const DIFFICULTYLEVELS_STRIDE: usize = 0x58;
pub(crate) const SKILLS_STRIDE: usize = 0x23C;
/// Compiled skills.txt expressions.
pub(crate) const SKILLSCODE_MEMBER: &str = r"data\global\excel\skillscode.bin";
/// Raw compiled missiles.txt expressions.
pub(crate) const MISSCODE_MEMBER: &str = r"data\global\excel\misscode.bin";

/// Item types used in combat checks.
pub(crate) mod itype {
    pub(crate) const THROWN_WEAPON: i32 = 48;
}

/// Use successive columns for levels 2-8, 9-16, 17-22, 23-28 and above 28.
pub(crate) fn level_breakpoints(level: i32, columns: &[i32; 5]) -> i32 {
    let c = columns;
    if level <= 1 {
        return 0;
    }
    if level > 0x1C {
        return (level - 0x1C) * c[4] + (c[3] + c[2]) * 6 + c[1] * 8 + c[0] * 7;
    }
    if level > 0x16 {
        return (level - 0x16) * c[3] + c[2] * 6 + c[1] * 8 + c[0] * 7;
    }
    if level > 0x10 {
        return (level - 0x10) * c[2] + c[1] * 8 + c[0] * 7;
    }
    if level > 8 {
        return (level - 8) * c[1] + c[0] * 7;
    }
    (level - 1) * c[0]
}

impl MissileRow {
    /// Decode one missile row.
    pub(crate) fn parse(r: &[u8]) -> Self {
        let five = |at: usize| -> [i32; 5] { std::array::from_fn(|k| i32_at(r, at + 4 * k)) };
        Self {
            native: false,
            flags: u32::from(u16_at(r, 0x04)),
            srv_do_func: i32::from(i16_at(r, 0x0C)),
            srv_hit_func: i32::from(i16_at(r, 0x0E)),
            srv_dmg_func: i32::from(i16_at(r, 0x10)),
            hit_class: i32::from(r[0x94]),
            range: i32::from(i16_at(r, 0x96)),
            lev_range: i32::from(i16_at(r, 0x98)),
            range_calc: None,
            radius_calc: None,
            clt_calc1: u32_at(r, 0x84),
            vel: i32::from(r[0x9A]),
            vel_lev: i32::from(r[0x9B]),
            max_vel: i32::from(r[0x9C]),
            accel: i32::from(i16_at(r, 0x9E)),
            hit_flags: u32_at(r, 0xA8),
            result_flags: i32::from(i16_at(r, 0xAC)),
            knockback: i32::from(r[0xAE] as i8),
            min_damage: i32_at(r, 0xB0),
            max_damage: i32_at(r, 0xB4),
            min_lev_dam: five(0xB8),
            max_lev_dam: five(0xCC),
            dmg_sym_per_calc: i32_at(r, 0xE0),
            etype: i32::from(r[0xE4]),
            emin: i32_at(r, 0xE8),
            emax: i32_at(r, 0xEC),
            min_e_lev: five(0xF0),
            max_e_lev: five(0x104),
            e_dmg_sym_per_calc: i32_at(r, 0x118),
            elen: i32_at(r, 0x11C),
            e_lev_len: std::array::from_fn(|k| i32_at(r, 0x120 + 4 * k)),
            src_damage: i32::from(r[0x12D]),
            src_miss_dmg: i32::from(r[0x12E]),
            holy: i32::from(r[0x12F]),
            activate: i32::from(r[0x136]),
            collide_type: i32::from(r[0x183]),
            collision: r[0x184] != 0,
            collide_kill: r[0x186] != 0,
            collide_friend: r[0x187] != 0,
            next_hit: r[0x188] != 0,
            next_delay: i32::from(r[0x189]),
            size: i32::from(r[0x18A]),
            to_hit: r[0x18B] != 0,
            always_explode: r[0x18C] != 0,
            skill: i32::from(i16_at(r, 0x194)),
            hit_shift: i32::from(r[0x196]),
            damage_rate: i32_at(r, 0x19C),
            hit_sub_missile: std::array::from_fn(|k| i32::from(i16_at(r, 0x24 + 2 * k))),
            hit_par1: i32_at(r, 0x4C),
            hit_par2: i32_at(r, 0x50),
            hit_par3: i32_at(r, 0x54),
            sub_missile: std::array::from_fn(|k| i32::from(i16_at(r, 0x18 + 2 * k))),
            param: std::array::from_fn(|k| i32_at(r, 0x38 + 4 * k)),
            srv_calc1: u32_at(r, 0x80),
            sub_loop: r[0x180] != 0,
            sub_start: i32::from(r[0x181]),
            sub_stop: i32::from(r[0x182]),
            d_param: [i32_at(r, 0x78), i32_at(r, 0x7C)],
            clt_param: std::array::from_fn(|k| i32_at(r, 0x58 + 4 * k)),
            c_hit_par: std::array::from_fn(|k| i32_at(r, 0x6C + 4 * k)),
            dmg_calc1: u32_at(r, 0x90),
            s_hit_calc1: u32_at(r, 0x88),
            prog_overlay: i32::from(i16_at(r, 0x36)),
        }
    }

    /// Physical damage bounds before synergy and HitShift.
    pub(crate) fn physical_raw(&self, level: i32) -> (i32, i32) {
        let min = self.min_damage.wrapping_add(level_breakpoints(level, &self.min_lev_dam));
        let max = self.max_damage.wrapping_add(level_breakpoints(level, &self.max_lev_dam));
        (min, max)
    }

    /// Elemental duration by missile level.
    pub(crate) fn elemental_length(&self, level: i32) -> i32 {
        let l = &self.e_lev_len;
        if level <= 0 {
            self.elen
        } else if level > 0x10 {
            self.elen.wrapping_add(7 * l[0] + 8 * l[1] + (level - 0x10) * l[2])
        } else if level > 8 {
            self.elen.wrapping_add(7 * l[0] + (level - 8) * l[1])
        } else {
            self.elen.wrapping_add((level - 1) * l[0])
        }
    }

    /// Elemental bounds before synergy and HitShift, plus duration.
    pub(crate) fn elemental_raw(&self, level: i32) -> (i32, i32, i32) {
        let min = self.emin.wrapping_add(level_breakpoints(level, &self.min_e_lev));
        let max = self.emax.wrapping_add(level_breakpoints(level, &self.max_e_lev));
        (min, max, self.elemental_length(level))
    }
}

/// `CharStats.txt` per class: LifePerLevel 0x43, StaminaPerLevel 0x44, ManaPerLevel 0x45,
/// BlockFactor 0x49, StatPerLevel 0x50, WalkVelocity 0x40, RunVelocity 0x41.
pub(crate) fn class_levels(charstats: &[u8], roster: PlayerClasses) -> io::Result<Vec<ClassLevel>> {
    let (count, rows) = table_records(charstats, "charstats.bin", CHARSTATS_STRIDE)?;
    if count as usize > roster.count() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "too many charstats class records"));
    }
    Ok(rows
        .chunks_exact(CHARSTATS_STRIDE)
        .map(|r| ClassLevel {
            minimum_casting_delay: 0,
            life_per_level: r[0x43],
            stamina_per_level: r[0x44],
            mana_per_level: r[0x45],
            block_factor: i32::from(r[0x49]),
            stat_per_level: i32::from(r[0x50] as i8),
            // Legacy stores PercentStr here and awards a fixed skill point per level.
            skills_per_level: if roster == PlayerClasses::RotW { i32::from(r[0x36]) } else { 1 },
            walk_velocity: i32::from(r[0x40]),
            run_velocity: i32::from(r[0x41]),
        })
        .collect())
}

/// `DifficultyLevels.txt` of one difficulty: `DeathExpPenalty` (dword 1), `LifeStealDivisor`
/// 0x28, `ManaStealDivisor` 0x2C.
pub(crate) fn difficulty_row(difficultylevels: &[u8], difficulty: u8) -> io::Result<(i32, (i32, i32))> {
    let (_, rows) = table_records(difficultylevels, "difficultylevels.bin", DIFFICULTYLEVELS_STRIDE)?;
    let r = rows
        .chunks_exact(DIFFICULTYLEVELS_STRIDE)
        .nth(usize::from(difficulty))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "difficultylevels.bin has no row for the difficulty"))?;
    Ok((i32_at(r, 4), (i32_at(r, 0x28), i32_at(r, 0x2C))))
}

/// `DifficultyLevels.txt` `HireableBossDamagePercent` (dword 0x38) of one difficulty.
pub(crate) fn hireable_boss_damage_percent(difficultylevels: &[u8], difficulty: u8) -> io::Result<i32> {
    let (_, rows) = table_records(difficultylevels, "difficultylevels.bin", DIFFICULTYLEVELS_STRIDE)?;
    rows.chunks_exact(DIFFICULTYLEVELS_STRIDE)
        .nth(usize::from(difficulty))
        .map(|r| i32_at(r, 0x38))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "difficultylevels.bin has no row for the difficulty"))
}

pub(crate) fn missile_rows(missiles: &[u8]) -> io::Result<Vec<MissileRow>> {
    let (_, rows) = table_records(missiles, "missiles.bin", MISSILES_STRIDE)?;
    Ok(rows.chunks_exact(MISSILES_STRIDE).map(MissileRow::parse).collect())
}

/// Skills.txt offsets are flags 0x04, charclass 0x0C, range 0x14, seqinput 0x16, itypea1 0x18,
/// srvdofunc 0x2E and EType 0x1DC. Thrown bonuses require a thrown type and range 2.
pub(crate) fn skill_rows(skills: &[u8], tables: &ItemTables) -> io::Result<Vec<SkillRow>> {
    let (_, rows) = table_records(skills, "skills.bin", SKILLS_STRIDE)?;
    Ok(rows
        .chunks_exact(SKILLS_STRIDE)
        .map(|r| {
            let itypea1 = i32::from(i16_at(r, 0x18));
            let range = i32::from(r[0x14]);
            SkillRow {
                native: false,
                always_hit: false,
                flags: u32_at(r, 0x04),
                charclass: i32::from(r[0x0C] as i8),
                range,
                seqinput: i32::from(r[0x16] as i8),
                itypea1,
                srvdofunc: i32::from(i16_at(r, 0x2E)),
                etype: i32::from(r[0x1DC]),
                thrown_gate: itypea1 > 0 && tables.equivalent(itypea1, itype::THROWN_WEAPON) && range == 2,
                flags_hi: r[0x08],
                anim: i32::from(r[0x10] as i8),
                monanim: i32::from(r[0x11] as i8),
                reqlevel: i32::from(i16_at(r, 0x174)),
                aitype: i32::from(r[0x230]),
                aibonus: i32::from(i16_at(r, 0x232)),
                seqnum: i32::from(r[0x13] as i8),
                seqtrans: i32::from(r[0x12] as i8),
                weapsel: i32::from(r[0x168] as i8),
                srvstfunc: i32::from(i16_at(r, 0x2C)),
                srvstopfunc: 0,
                srvmissile: std::array::from_fn(|k| i32::from(i16_at(r, 0x46 + 2 * k))),
                auralencalc: i32_at(r, 0x60),
                aurarangecalc: i32_at(r, 0x64),
                aurastatcalc: std::array::from_fn(|k| i32_at(r, 0x68 + 4 * k)),
                aurafilter: i32_at(r, 0x50),
                aurastat0: i32::from(i16_at(r, 0x54)),
                aurastate: i32::from(i16_at(r, 0x80)),
                auratargetstate: i32::from(i16_at(r, 0x82)),
                summon: i32::from(i16_at(r, 0xBC)),
                pettype: i32::from(r[0xBE] as i8),
                passivestate: i32::from(i16_at(r, 0x94)),
                passiveitype: i32::from(i16_at(r, 0x96)),
                stsound: i32::from(i16_at(r, 0xFC)),
                passivestat: std::array::from_fn(|k| if k < MAIN_PASSIVE_SLOTS { i32::from(i16_at(r, 0x98 + 2 * k)) } else { -1 }),
                passivecalc: std::array::from_fn(|k| if k < MAIN_PASSIVE_SLOTS { i32_at(r, 0xA4 + 4 * k) } else { -1 }),
                petmax: i32_at(r, 0xC0),
                sumskill: std::array::from_fn(|k| i32::from(i16_at(r, 0xC4 + 2 * k))),
                sumskcalc: std::array::from_fn(|k| i32_at(r, 0xD0 + 4 * k)),
                calc: std::array::from_fn(|k| if k < 4 { i32_at(r, 0x138 + 4 * k) } else { -1 }),
                param: std::array::from_fn(|k| if k < 8 { i32_at(r, 0x148 + 4 * k) } else { 0 }),
                skpoints: i32_at(r, 0x170),
                minmana: i16_at(r, 0x186),
                manashift: i16_at(r, 0x188),
                mana: i16_at(r, 0x18A),
                lvlmana: i16_at(r, 0x18C),
                attackrank: r[0x18E],
                line_of_sight: r[0x18F],
                delay: i32_at(r, 0x190),
                global_delay: -1,
                to_hit: i32_at(r, 0x198),
                lev_to_hit: i32_at(r, 0x19C),
                to_hit_calc: i32_at(r, 0x1A0),
                hit_shift: i32::from(r[0x1A4] as i8),
                src_dam: i32::from(r[0x1A5]),
                min_dam: i32_at(r, 0x1A8),
                max_dam: i32_at(r, 0x1AC),
                min_lev_dam: std::array::from_fn(|k| i32_at(r, 0x1B0 + 4 * k)),
                max_lev_dam: std::array::from_fn(|k| i32_at(r, 0x1C4 + 4 * k)),
                dmg_sym_per_calc: i32_at(r, 0x1D8),
                emin: i32_at(r, 0x1E0),
                emax: i32_at(r, 0x1E4),
                e_min_lev: std::array::from_fn(|k| i32_at(r, 0x1E8 + 4 * k)),
                e_max_lev: std::array::from_fn(|k| i32_at(r, 0x1FC + 4 * k)),
                e_dmg_sym_per_calc: i32_at(r, 0x210),
                elen: i32_at(r, 0x214),
                e_lev_len: std::array::from_fn(|k| i32_at(r, 0x218 + 4 * k)),
                e_len_sym_per_calc: i32_at(r, 0x224),
                aurastat: std::array::from_fn(|k| i32::from(i16_at(r, 0x54 + 2 * k))),
                auraevent: std::array::from_fn(|k| i32::from(i16_at(r, 0x84 + 2 * k))),
                auraeventfunc: std::array::from_fn(|k| i32::from(i16_at(r, 0x8A + 2 * k))),
                auraevent4: None,
                tgtoverlay: i32::from(i16_at(r, 0x108)),
                prgoverlay: i32::from(i16_at(r, 0x10C)),
                cltoverlaya: i32::from(i16_at(r, 0x110)),
                srvoverlay: i32::from(i16_at(r, 0x4E)),
                perdelay: i32_at(r, 0x128),
                result_flags: i32::from(i16_at(r, 0x12E)),
                hit_flags: i32_at(r, 0x130),
                hit_class: i32_at(r, 0x134),
                startmana: i16_at(r, 0x184),
                srvprgfunc: std::array::from_fn(|k| i32::from(i16_at(r, 0x30 + 2 * k))),
                prgcalc: std::array::from_fn(|k| i32_at(r, 0x38 + 4 * k)),
                prgdam: i32::from(r[0x44]),
                prgchargesconsumed: 0,
                summode: i32::from(r[0xBF] as i8),
                sumumod: i32::from(i16_at(r, 0xE4)),
                sumoverlay: i32::from(i16_at(r, 0xE6)),
                restrict: i32::from(r[0x228] as i8),
                restrict_states: std::array::from_fn(|k| i32::from(i16_at(r, 0x22A + 2 * k))),
                item_target: r[0x120],
                item_effect: i16_at(r, 0x16A),
                skilldesc: i16_at(r, 0x194),
                skill_page: 0,
                descmissile: [None; 3],
            }
        })
        .collect())
}

/// The installed rows of a game: the class rows, the difficulty row, every missile and skill
/// row and the class records of GetHit, Block and Death (HTH).
pub(crate) fn combat_rules(
    charstats: &[u8],
    difficultylevels: &[u8],
    missiles: &[u8],
    skills: &[u8],
    skill_code: &[u8],
    miss_code: &[u8],
    tables: &ItemTables,
    anim: &AnimData,
    difficulty: u8,
) -> io::Result<CombatRules> {
    let (death_exp_penalty, steal_divisor) = difficulty_row(difficultylevels, difficulty)?;
    let records = |code: &str| -> Vec<AnimRecord> {
        anim.roster.tokens().iter().map(|class| anim.record_or_default(&format!("{class}{code}"))).collect()
    };
    Ok(CombatRules {
        classes: class_levels(charstats, anim.roster)?,
        steal_divisor,
        death_exp_penalty,
        hireable_boss_damage_percent: hireable_boss_damage_percent(difficultylevels, difficulty)?,
        gethit: records("GHHTH"),
        block: records("BLHTH"),
        death: records("DTHTH"),
        missiles: missile_rows(missiles)?,
        skills: std::sync::Arc::new(skill_rows(skills, tables)?),
        prevent_town_portal: Vec::new(),
        skill_code: std::sync::Arc::new(skill_code.to_vec()),
        miss_code: std::sync::Arc::new(miss_code.to_vec()),
        sorc: super::skill_sor::difficulty_columns(difficultylevels, difficulty)?,
        aura_stats: std::sync::Arc::new(super::aura::aura_stats(&tables.stat_costs)),
        druid: Default::default(),
        summon: Default::default(),
        monskill: Default::default(),
        overlay_count: None,
    })
}

/// Apply the native column layout only after checking that the companion rows
/// correspond one-to-one to the main skill table.
pub(crate) fn load_native_parameters(
    rules: &mut CombatRules,
    charstats: &[u8],
    skills: &[u8],
    extra: &[u8],
    missiles: &[u8],
) -> io::Result<()> {
    const EXTRA_STRIDE: usize = 0x90;
    let (_, classes) = table_records(charstats, "charstats.bin", CHARSTATS_STRIDE)?;
    let (count, skills) = table_records(skills, "skills.bin", SKILLS_STRIDE)?;
    let (ext_count, extra) = table_records(extra, "skills_ext.bin", EXTRA_STRIDE)?;
    let (_, missiles) = table_records(missiles, "missiles.bin", MISSILES_STRIDE)?;
    if ext_count != count || count as usize != rules.skills.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "skills_ext.bin row count differs from skills.bin"));
    }
    for (class, r) in rules.classes.iter_mut().zip(classes.chunks_exact(CHARSTATS_STRIDE)) {
        class.minimum_casting_delay = i32::from(r[0x3b]);
    }
    let records = skills.chunks_exact(SKILLS_STRIDE).zip(extra.chunks_exact(EXTRA_STRIDE));
    for (row, (r, ext)) in std::sync::Arc::make_mut(&mut rules.skills).iter_mut().zip(records) {
        row.native = true;
        row.always_hit = ext[0x8b] != 0;
        row.prgchargesconsumed = i32::from(r[0x45]);
        row.global_delay = i32_at(r, 0xb8);
        row.srvstopfunc = i32::from(i16_at(ext, 0x80));
        let event = i32::from(i16_at(r, 0x90));
        let func = i32::from(i16_at(r, 0x92));
        row.auraevent4 = (event >= 0 && func > 0).then_some((event, func));
        for (i, param) in row.param[8..].iter_mut().enumerate() {
            *param = i32_at(ext, 4 * i);
        }
        for (i, calc) in row.calc[4..].iter_mut().enumerate() {
            *calc = i32_at(ext, 0x30 + 4 * i);
        }
        for (i, stat) in row.passivestat[MAIN_PASSIVE_SLOTS..].iter_mut().enumerate() {
            *stat = i32::from(i16_at(ext, 0x48 + 2 * i));
        }
        for (i, calc) in row.passivecalc[MAIN_PASSIVE_SLOTS..].iter_mut().enumerate() {
            *calc = i32_at(ext, 0x5C + 4 * i);
        }
    }
    for (row, r) in rules.missiles.iter_mut().zip(missiles.chunks_exact(MISSILES_STRIDE)) {
        row.native = true;
        // The entire pair of legacy range words is a single bytecode offset.
        row.range = 0;
        row.lev_range = 0;
        row.range_calc = u32::try_from(i32_at(r, 0x96)).ok();
        row.radius_calc = u32::try_from(i32_at(r, 0x190)).ok();
    }
    Ok(())
}

/// Read the one-based skill page for tab bonuses and the three description missile IDs
/// for calculation codes 0x1A..=0x25 and 0x2B..=0x30.
pub(crate) fn load_skilldesc(rules: &mut CombatRules, skilldesc: &[u8]) -> io::Result<()> {
    const SKILLDESC_STRIDE: usize = 0x120;
    let (_, desc) = table_records(skilldesc, "skilldesc.bin", SKILLDESC_STRIDE)?;
    let skills = std::sync::Arc::make_mut(&mut rules.skills);
    for row in skills.iter_mut() {
        let Some(idx) = usize::try_from(row.skilldesc).ok() else { continue };
        let Some(rec) = desc.get(idx * SKILLDESC_STRIDE..(idx + 1) * SKILLDESC_STRIDE) else { continue };
        row.skill_page = rec[0x02] as i8;
        row.descmissile = std::array::from_fn(|k| {
            let id = i16_at(rec, 0x3C + 2 * k);
            (id >= 0).then_some(id)
        });
    }
    Ok(())
}

/// Resolve two usable arms with the right arm as the default primary.
pub(crate) fn resolve_weapon_class(class: i32, right: Option<&WeaponProfile>, left: Option<&WeaponProfile>) -> String {
    weapon_class(class, right, left, false, super::weapon_handedness(class, right, left))
}

/// Pick a usable weapon component in body order. Only paired Barbarian weapons use
/// primary order. Handedness still counts both occupied slots, even disabled items.
fn weapon_class(
    class: i32,
    right: Option<&WeaponProfile>,
    left: Option<&WeaponProfile>,
    left_primary: bool,
    handedness: i32,
) -> String {
    const BARBARIAN: i32 = 4;
    const ASSASSIN: i32 = 6;
    let anim_class = |p: &WeaponProfile| WEAPON_CLASSES.iter().position(|c| *c == p.wclass).unwrap_or(0);
    let Some(w) = [right, left].into_iter().flatten().find(|p| matches!(p.component, 5 | 6)) else {
        return "HTH".to_string();
    };
    if let (Some(r), Some(l)) = (right, left)
        && r.is_a(super::ITYPE_WEAPON) && l.is_a(super::ITYPE_WEAPON)
    {
        if class == BARBARIAN {
            let (primary, secondary) = if left_primary { (l, r) } else { (r, l) };
            let code = match (anim_class(primary), anim_class(secondary)) {
                (2, 3) => "1JS",
                (3, 3) => "1JT",
                (3, 2) => "1ST",
                _ => "1SS",
            };
            return code.to_string();
        }
        if class == ASSASSIN {
            return "HT2".to_string();
        }
    }
    if handedness == 2 { w.wclass2.clone() } else { w.wclass.clone() }
}

/// A player's arms from the equipped item classes: the active weapon decides the animation
/// class (`HTH` without one) and the `{CLASS}A1{wclass}` / `{CLASS}TH{wclass}` records.
pub(crate) fn arms(anim: &AnimData, class: i32, weapon: Option<Equipped>, other: Option<Equipped>) -> Arms {
    let wclass = equipped_class(class, weapon.as_ref(), other.as_ref(), [true, true], None);
    arms_with_class(anim, class, weapon, other, &wclass)
}

pub(super) fn equipped_class(
    class: i32,
    right: Option<&Equipped>,
    left: Option<&Equipped>,
    enabled: [bool; 2],
    primary: Option<u32>,
) -> String {
    let handedness = super::weapon_handedness(class, right.map(|w| &w.profile), left.map(|w| &w.profile));
    weapon_class(
        class,
        right.filter(|w| enabled[0] && !w.broken).map(|w| &w.profile),
        left.filter(|w| enabled[1] && !w.broken).map(|w| &w.profile),
        left.is_some_and(|w| Some(w.guid) == primary),
        handedness,
    )
}

pub(super) fn arms_with_class(anim: &AnimData, class: i32, weapon: Option<Equipped>, other: Option<Equipped>, wclass: &str) -> Arms {
    let token = anim.roster.tokens().get(class as usize).copied().unwrap_or("AM");
    let weapon_anim_class = WEAPON_CLASSES.iter().position(|c| *c == wclass).unwrap_or(0) as u32;
    Arms {
        attack: anim.record_or_default(&format!("{token}A1{wclass}")),
        throw: anim.record_or_default(&format!("{token}TH{wclass}")),
        cast: anim.record_or_default(&format!("{token}SC{wclass}")),
        sequence: anim.record_or_default(&format!("{token}SQ{wclass}")),
        skill1: anim.record_or_default(&format!("{token}S1{wclass}")),
        kick: anim.record_or_default(&format!("{token}KK{wclass}")),
        skill2: anim.record_or_default(&format!("{token}S2{wclass}")),
        boots: None,
        weapon,
        other,
        weapon_anim_class,
        reserve: Vec::new(),
        reequip_weapon: None,
    }
}

impl WeaponProfile {
    /// Load the weapon class and all matching item types.
    pub(crate) fn from_tables(tables: &ItemTables, class: i32) -> Option<Self> {
        let row = tables.item(class)?;
        let r = &row.0;
        let types = (0..tables.types.len() as i32).filter(|&t| tables.is_a(class, t)).collect::<Vec<_>>();
        let item_type = row.item_type();
        let throwable = tables.item_type_row(item_type).is_some_and(|t| t.throwable());
        // ItemTypes.txt offsets are 0x11 for reload and 0x12 for reequip.
        let type_byte = |at: usize| tables.item_type_row(item_type).is_some_and(|t| t.0.get(at).is_some_and(|&b| b != 0));
        let wclass = [r[0xC0], r[0xC1], r[0xC2]];
        let wclass2 = [r[0xC4], r[0xC5], r[0xC6]];
        Some(Self {
            class,
            item_type,
            hit_class: r[0x13C],
            wclass: String::from_utf8_lossy(&wclass).trim_end_matches(['\0', ' ']).to_ascii_uppercase(),
            wclass2: String::from_utf8_lossy(&wclass2).trim_end_matches(['\0', ' ']).to_ascii_uppercase(),
            wsm: row.speed(),
            range_adder: r[0x104],
            str_bonus: i32::from(i16_at(r, 0x106)),
            dex_bonus: i32::from(i16_at(r, 0x108)),
            two_handed: r[0x11C] != 0,
            one_or_two_handed: row.one_or_two_handed(),
            throwable,
            component: row.component(),
            reload: type_byte(0x11),
            reequip: type_byte(0x12),
            stackable: row.stackable(),
            max_stack: row.max_stack(),
            missile_type: i32::from(u16_at(r, 0xFA)),
            min_dam: i32::from(row.min_dam()),
            max_dam: i32::from(row.max_dam()),
            min_dam2: i32::from(row.min_dam2()),
            max_dam2: i32::from(row.max_dam2()),
            min_mis_dam: i32::from(row.min_mis_dam()),
            max_mis_dam: i32::from(row.max_mis_dam()),
            types,
        })
    }
}
