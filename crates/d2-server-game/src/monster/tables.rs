//! MonStats and MonStats2 rows occupy 0x1A8 and 0x134 bytes. The latter stores the weapon class
//! at 0x10 and animation flags at 0x104. MonLvl rows hold 0x78 bytes of difficulty-scaled stats.
//! Experience rows store per-class thresholds and a ratio. Animation records contain an
//! eight-byte name, frame count, speed and 144 flags.

use std::io;
use std::sync::Arc;

use crate::player_classes::PlayerClasses;
use crate::preset_resources::{monstats::MonProps, table_records};

pub(crate) const MONLVL_MEMBER: &str = r"data\global\excel\monlvl.bin";
pub(crate) const EXPERIENCE_MEMBER: &str = r"data\global\excel\experience.bin";
pub(crate) const ANIMDATA_MEMBER: &str = r"data\global\animdata.d2";

const MONSTATS_STRIDE: usize = 0x1A8;
const MONSTATS2_STRIDE: usize = 0x134;
const MONLVL_STRIDE: usize = 0x78;
const ANIM_RECORD: usize = 160;

fn i16_at(row: &[u8], at: usize) -> i16 {
    i16::from_le_bytes([row[at], row[at + 1]])
}

fn i32_at(row: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(row[at..at + 4].try_into().expect("four bytes"))
}

fn by_difficulty(row: &[u8], at: usize) -> [i16; 3] {
    [i16_at(row, at), i16_at(row, at + 2), i16_at(row, at + 4)]
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// The MonStats/MonStats2 fields of one class outside [`super::ai::MonStatsAi`].
#[derive(Clone, Debug, Default)]
pub(crate) struct MonClass {
    pub(crate) id: i32,
    pub(crate) base_id: i32,
    pub(crate) mon_props: Option<Arc<MonProps>>,
    pub(crate) equipment: Option<Arc<[crate::preset_resources::monequip::Row]>>,
    pub(crate) flags: [u8; 4],
    pub(crate) code: [u8; 4],
    pub(crate) velocity: i16,
    pub(crate) run: i16,
    /// `spawn` (0x20), `spawnx` (0x22), `spawny` (0x23) and `spawnmode` (0x24): the class a
    /// nest or spawner creates, its offset from the spawner and its mode.
    pub(crate) spawn: i16,
    pub(crate) spawn_x: i8,
    pub(crate) spawn_y: i8,
    pub(crate) spawn_mode: i8,
    /// MissA1, MissA2, MissS1..S4, MissC, MissSQ.
    pub(crate) missiles: [i16; 8],
    pub(crate) align: u8,
    pub(crate) cannot_desecrate: bool,
    pub(crate) cannot_herald: bool,
    pub(crate) no_prevent_monster_heal: bool,
    pub(crate) aidel: [u8; 3],
    /// TreasureClass1..4 per difficulty.
    pub(crate) treasure: [[i16; 4]; 3],
    /// `TCQuestId` (0x9E): the quest whose state selects TreasureClass4.
    pub(crate) tc_quest_id: i8,
    /// Quest state bit at 0x9F checked alongside previous completion and pending reward.
    pub(crate) tc_quest_cp: u8,
    pub(crate) drain: [u8; 3],
    pub(crate) to_block: [u8; 3],
    /// Shield eligibility by the current SH component variant.
    pub(crate) shield_variants: [bool; 12],
    pub(crate) act2_skeleton_shields: [bool; 5],
    pub(crate) crit: i8,
    /// Owner skill supplying physical damage and attack rating on mode changes.
    pub(crate) skill_damage: i16,
    pub(crate) level: [i16; 3],
    pub(crate) min_hp: [i16; 3],
    pub(crate) max_hp: [i16; 3],
    pub(crate) ac: [i16; 3],
    pub(crate) a1_th: [i16; 3],
    pub(crate) a2_th: [i16; 3],
    pub(crate) s1_th: [i16; 3],
    pub(crate) exp: [i16; 3],
    pub(crate) a1_min: [i16; 3],
    pub(crate) a1_max: [i16; 3],
    pub(crate) a2_min: [i16; 3],
    pub(crate) a2_max: [i16; 3],
    /// Skill 1 damage bounds at 0xF2 and 0xF8.
    pub(crate) s1_min: [i16; 3],
    pub(crate) s1_max: [i16; 3],
    /// Elemental triggers by slot, with a separate chance for each difficulty.
    pub(crate) el_mode: [u8; 3],
    pub(crate) el_type: [u8; 3],
    pub(crate) el_pct: [[u8; 3]; 3],
    /// All three combat triggers request the first elemental bounds and duration.
    pub(crate) el1_min: [i16; 3],
    pub(crate) el1_max: [i16; 3],
    pub(crate) el1_dur: [i16; 3],
    /// ResDm, ResMa, ResFi, ResLi, ResCo, ResPo.
    pub(crate) resists: [[i16; 3]; 6],
    /// One reveal bit for each of the eight skill slots.
    pub(crate) send_skills: u8,
    pub(crate) skills: [i16; 8],
    /// Cold effect by difficulty at 0x168.
    pub(crate) cold_effect: [i8; 3],
    pub(crate) damage_regen: i32,
    pub(crate) spl_end_death: u8,
    /// `minion1`: the class a `SplEndDeath` 1 unit turns into at the end of its death.
    pub(crate) minion1: i16,
    /// `MonType`: the monster type item stats against a type compare with.
    pub(crate) mon_type: i16,
    pub(crate) spl_get_mode_chart: i8,
    /// Generic animation endings use the base class even when only a variant is in the area.
    pub(crate) base_spl_end_generic: bool,
    /// MonStats2 BaseW (three-letter weapon class).
    pub(crate) base_weapon: [u8; 3],
    /// MonStats2 A1mv bytes (anim-mode sequence bits).
    pub(crate) a1mv: [u8; 2],
    /// MonStats2 `InfernoLen` (0x108) and `InfernoAnim` (0x109).
    pub(crate) inferno_len: u8,
    pub(crate) inferno_anim: u8,
    /// External resurrection uses the target's mode and an optional skill from its own list.
    pub(crate) resurrect_mode: Option<u8>,
    pub(crate) resurrect_skill: u16,
    /// MonStats2 mDT bytes.
    pub(crate) mdt: [u8; 2],
    /// MonStats2 footprint dimensions for collision removal.
    pub(crate) size_x: u8,
    pub(crate) size_y: u8,
    /// Target height at MonStats2 offset 0x0B, zero without a row.
    pub(crate) height: u8,
    pub(crate) melee_rng: u8,
    pub(crate) hit_class: u8,
    /// Spawn collision at MonStats2 offset 0x0A, absent without a row.
    pub(crate) spawn_col: Option<u8>,
    /// MonStats2 components at 0x15, champion pack shift at 0x25 and piece count at 0xEC.
    pub(crate) components: super::components::ComponentRow,
    /// MonStats2 flag word at 0x04.
    pub(crate) flags2: u32,
    /// Walk and run frame times derived during loading.
    pub(crate) walk_anim_speed: i32,
    pub(crate) run_anim_speed: i32,
}

impl MonClass {
    /// Diablo, the Doom Knight and Diablo Clone count as shielded regardless of
    /// appearance. The Iron Wolf's shield is cosmetic.
    pub(crate) fn can_block(&self, variant: u8, act2: bool) -> bool {
        if self.flag(flag::NO_SHIELD_BLOCK) || matches!(self.id, 243 | 310 | 333) {
            return true;
        }
        if self.id == 359 || variant >= self.components.counts[7] {
            return false;
        }
        let shields: &[bool] = if act2 && self.base_id == 0 { &self.act2_skeleton_shields } else { &self.shield_variants };
        shields.get(usize::from(variant)).copied().unwrap_or(false)
    }

    /// Test a MonStats flag by bit offset.
    pub(crate) fn flag(&self, bit: usize) -> bool {
        self.flags[bit >> 3] & (1 << (bit & 7)) != 0
    }

    /// Two-letter animation token with trailing spaces treated as terminators.
    pub(crate) fn token(&self) -> String {
        self.code.iter().take_while(|b| **b != 0 && **b != b' ').map(|b| *b as char).collect()
    }

    /// Test a MonStats2 flag by bit offset.
    pub(crate) fn flag2(&self, bit: u32) -> bool {
        self.flags2 & (1 << (bit & 31)) != 0
    }

    /// Check the MonStats2 animation mode mask.
    pub(crate) fn mdt_flag(&self, bit: usize) -> bool {
        self.mdt[bit >> 3] & (1 << (bit & 7)) != 0
    }

    pub(crate) fn weapon_class(&self) -> String {
        self.base_weapon.iter().take_while(|b| **b != 0 && **b != b' ').map(|b| *b as char).collect()
    }

    /// Only composite deaths retain the monster's base weapon in Death and Dead.
    pub(crate) fn animation_weapon(&self, mode: u32) -> String {
        use super::ai::mode::{DEAD, DEATH};
        if matches!(mode, DEATH | DEAD) && !self.flag2(flag::COMPOSITE_DEATH) {
            "HTH".into()
        } else {
            self.weapon_class()
        }
    }

    /// AI switching requires movement bit 2 and `switchai` bit 16. Boss bit 6 prevents it.
    pub(crate) fn can_switch_ai(&self) -> bool {
        self.mdt_flag(2) && !self.flag(flag::BOSS) && self.flag(16)
    }
}

/// Bit offsets in the MonStats flags.
pub(crate) mod flag {
    pub(crate) const NO_RATIO: usize = 2;
    pub(crate) const NPC: usize = 8;
    /// `inTown`: the monster may hit units in town rooms.
    pub(crate) const IN_TOWN: usize = 10;
    pub(crate) const L_UNDEAD: usize = 11;
    pub(crate) const H_UNDEAD: usize = 12;
    pub(crate) const DEMON: usize = 13;
    pub(crate) const KILLABLE: usize = 15;
    /// Mark summoners so they do not count toward the level's spawn total.
    pub(crate) const NEVER_COUNT: usize = 18;
    /// `deathDmg`: the death start runs the class's death damage.
    pub(crate) const DEATH_DMG: usize = 20;
    /// `NoShldBlock` allows blocking without a shield.
    pub(crate) const NO_SHIELD_BLOCK: usize = 26;
    /// Boss flag.
    pub(crate) const BOSS: usize = 6;
    /// Prime evil flag in byte 0 bit 7.
    pub(crate) const PRIME_EVIL: usize = 7;
    /// MonStats2 `isAtt` (flag dword bit 9).
    pub(crate) const IS_ATT: u32 = 9;
    /// MonStats2 `compositeDeath`.
    pub(crate) const COMPOSITE_DEATH: u32 = 16;
    /// MonStats2 `objCol` enables a separate collision object.
    pub(crate) const OBJ_COL: u32 = 18;
    /// MonStats2 `deadCol` (flag dword bit 19).
    pub(crate) const DEAD_COL: u32 = 19;
}

pub(crate) struct MonClassTable {
    rows: Vec<MonClass>,
}

pub(crate) struct NativeMonFlags {
    pub(crate) cannot_desecrate: bool,
    pub(crate) cannot_herald: bool,
    pub(crate) no_prevent_monster_heal: bool,
}

impl MonClassTable {
    /// The native companion table is indexed by the same class ID as MonStats.
    pub(crate) fn native_flags(monstats: &[u8], extension: &[u8]) -> io::Result<Vec<NativeMonFlags>> {
        let (classes, _) = table_records(monstats, "monstats.bin", MONSTATS_STRIDE)?;
        let (count, rows) = table_records(extension, "monstats_ext.bin", 0x20)?;
        if count != classes {
            return Err(invalid(format!("monstats_ext.bin has {count} rows for {classes} monster classes")));
        }
        Ok(rows.chunks_exact(0x20).map(|row| NativeMonFlags {
            cannot_desecrate: row[0x18] != 0,
            cannot_herald: row[0x19] != 0,
            no_prevent_monster_heal: row[0x1a] != 0,
        }).collect())
    }

    pub(crate) fn parse(monstats: &[u8], monstats2: &[u8], anim: &AnimData) -> io::Result<Self> {
        Self::parse_with_props(monstats, monstats2, anim, &[], &[])
    }

    pub(crate) fn parse_with_props(
        monstats: &[u8], monstats2: &[u8], anim: &AnimData, props: &[Arc<MonProps>], shield_codes: &[bool],
    ) -> io::Result<Self> {
        let (_, stats) = table_records(monstats, "monstats.bin", MONSTATS_STRIDE)?;
        let (_, stats2) = table_records(monstats2, "monstats2.bin", MONSTATS2_STRIDE)?;
        let stats2: Vec<&[u8]> = stats2.chunks_exact(MONSTATS2_STRIDE).collect();
        let mut rows: Vec<MonClass> = stats
            .chunks_exact(MONSTATS_STRIDE)
            .enumerate()
            .map(|(index, row)| {
                let base_id = i16_at(row, 0x02);
                let base = usize::try_from(base_id).ok().and_then(|id| stats.chunks_exact(MONSTATS_STRIDE).nth(id));
                let mut class = MonClass {
                    id: index as i32,
                    base_id: i32::from(base_id),
                    mon_props: MonProps::for_class(row, props),
                    equipment: None,
                    flags: [row[0x0C], row[0x0D], row[0x0E], row[0x0F]],
                    code: [row[0x10], row[0x11], row[0x12], row[0x13]],
                    velocity: i16_at(row, 0x32),
                    run: i16_at(row, 0x34),
                    spawn: i16_at(row, 0x20),
                    spawn_x: row[0x22] as i8,
                    spawn_y: row[0x23] as i8,
                    spawn_mode: row[0x24] as i8,
                    align: row[0x4C],
                    aidel: [row[0x4F], row[0x50], row[0x51]],
                    drain: [row[0xA0], row[0xA1], row[0xA2]],
                    to_block: [row[0xA3], row[0xA4], row[0xA5]],
                    crit: row[0xA6] as i8,
                    skill_damage: i16_at(row, 0xA8),
                    level: by_difficulty(row, 0xAA),
                    min_hp: by_difficulty(row, 0xB0),
                    max_hp: by_difficulty(row, 0xB6),
                    ac: by_difficulty(row, 0xBC),
                    a1_th: by_difficulty(row, 0xC2),
                    a2_th: by_difficulty(row, 0xC8),
                    s1_th: by_difficulty(row, 0xCE),
                    exp: by_difficulty(row, 0xD4),
                    a1_min: by_difficulty(row, 0xDA),
                    a1_max: by_difficulty(row, 0xE0),
                    a2_min: by_difficulty(row, 0xE6),
                    a2_max: by_difficulty(row, 0xEC),
                    s1_min: by_difficulty(row, 0xF2),
                    s1_max: by_difficulty(row, 0xF8),
                    el_mode: std::array::from_fn(|i| row[0xFE + i]),
                    el_type: std::array::from_fn(|i| row[0x101 + i]),
                    el_pct: std::array::from_fn(|i| std::array::from_fn(|d| row[0x104 + 3 * i + d])),
                    el1_min: by_difficulty(row, 0x10E),
                    el1_max: by_difficulty(row, 0x120),
                    el1_dur: by_difficulty(row, 0x132),
                    damage_regen: i32_at(row, 0x1A0),
                    spl_end_death: row[0x1A4],
                    minion1: i16_at(row, 0x26),
                    mon_type: i16_at(row, 0x1C),
                    spl_get_mode_chart: row[0x1A5] as i8,
                    base_spl_end_generic: base.is_some_and(|row| row[0x1A6] != 0),
                    tc_quest_id: row[0x9E] as i8,
                    tc_quest_cp: row[0x9F],
                    cold_effect: [row[0x168] as i8, row[0x169] as i8, row[0x16A] as i8],
                    send_skills: row[0x16C],
                    ..MonClass::default()
                };
                for (k, missile) in class.missiles.iter_mut().enumerate() {
                    *missile = i16_at(row, 0x3A + 2 * k);
                }
                for (d, tc) in class.treasure.iter_mut().enumerate() {
                    for (k, value) in tc.iter_mut().enumerate() {
                        *value = i16_at(row, 0x86 + 8 * d + 2 * k);
                    }
                }
                for (k, resist) in class.resists.iter_mut().enumerate() {
                    *resist = by_difficulty(row, 0x144 + 6 * k);
                }
                for (k, skill) in class.skills.iter_mut().enumerate() {
                    *skill = i16_at(row, 0x170 + 2 * k);
                }
                if let Some(row2) = usize::try_from(i16_at(row, 0x18)).ok().and_then(|ex| stats2.get(ex)) {
                    class.base_weapon = [row2[0x10], row2[0x11], row2[0x12]];
                    class.a1mv = [row2[0x104], row2[0x105]];
                    class.inferno_len = row2[0x108];
                    class.inferno_anim = row2[0x109];
                    class.resurrect_mode = (row2[0x10B] < 16).then_some(row2[0x10B]);
                    class.resurrect_skill = u16::from_le_bytes([row2[0x10C], row2[0x10D]]);
                    class.mdt = [row2[0xF0], row2[0xF1]];
                    class.size_x = row2[0x08];
                    class.size_y = row2[0x09];
                    class.height = row2[0x0B];
                    class.spawn_col = Some(row2[0x0A]);
                    class.melee_rng = row2[0x0E];
                    class.hit_class = row2[0x14];
                    class.components.counts.copy_from_slice(&row2[0x15..0x25]);
                    let start = 0x26 + 7 * 12;
                    let count = usize::from(class.components.counts[7]).min(12);
                    for (shield, &code) in class.shield_variants.iter_mut().zip(&row2[start..start + count]) {
                        *shield = shield_codes.get(usize::from(code)).copied().unwrap_or(false);
                    }
                    class.components.pack_shift = row2[0x25];
                    class.components.total_pieces = row2[0xEC];
                    class.flags2 = i32_at(row2, 0x04) as u32;
                }
                class
            })
            .collect();
        compute_anim_speeds(&mut rows, anim);
        Ok(Self { rows })
    }

    pub(crate) fn class(&self, id: i32) -> Option<&MonClass> {
        self.rows.get(usize::try_from(id).ok()?)
    }
}

/// Derive walk and run frame times at load time. Without a unit, use the row's `BaseW` as an
/// approximation of the animation weapon code.
fn compute_anim_speeds(rows: &mut [MonClass], anim: &AnimData) {
    let size = rows.len() as i32;
    for index in 0..rows.len() {
        let mut base = rows[index].base_id;
        if base < 0 || base >= size {
            rows[index].base_id = index as i32;
            base = index as i32;
        }
        let base_row = rows[base as usize].clone();
        let walk_name = format!("{}WL{}", base_row.token(), base_row.weapon_class());
        let mut walk = anim.record_or_default(&walk_name).speed as u32;
        if base as usize != index && base_row.velocity > 0 {
            walk = (rows[index].velocity as i32 as u32).wrapping_mul(walk) / (base_row.velocity as i32 as u32);
        }
        let walk = (walk as i32).clamp(0, 0x7FFF);
        rows[index].walk_anim_speed = walk;
        let mut run = if index >= 0x19A {
            let run_name = format!("{}RN{}", base_row.token(), base_row.weapon_class());
            anim.record_or_default(&run_name).speed
        } else {
            // The classic rows halve the base row's walk value as already stored.
            rows[base as usize].walk_anim_speed / 2
        };
        if base as usize != index && base_row.run > 0 {
            run = (i32::from(rows[index].run).wrapping_mul(run) as u32 / (i32::from(base_row.run) as u32)) as i32;
        }
        rows[index].run_anim_speed = run.clamp(0, 0x7FFF);
    }
}

/// One MonLvl row with each column indexed by `champion * 3 + difficulty`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MonLvl {
    pub(crate) ac: [i32; 6],
    pub(crate) th: [i32; 6],
    pub(crate) hp: [i32; 6],
    pub(crate) dm: [i32; 6],
    pub(crate) xp: [i32; 6],
}

pub(crate) struct MonLvlTable {
    rows: Vec<MonLvl>,
}

impl MonLvlTable {
    pub(crate) fn parse(bytes: &[u8]) -> io::Result<Self> {
        let (_, records) = table_records(bytes, "monlvl.bin", MONLVL_STRIDE)?;
        let column = |row: &[u8], at: usize| -> [i32; 6] {
            std::array::from_fn(|i| i32_at(row, at + 4 * i))
        };
        let rows = records
            .chunks_exact(MONLVL_STRIDE)
            .map(|row| MonLvl {
                ac: column(row, 0x00),
                th: column(row, 0x18),
                hp: column(row, 0x30),
                dm: column(row, 0x48),
                xp: column(row, 0x60),
            })
            .collect();
        Ok(Self { rows })
    }

    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(crate) fn row(&self, level: usize) -> Option<&MonLvl> {
        self.rows.get(level)
    }
}

/// Experience.bin rows: row 0 holds the max levels, row `level + 1` the level's threshold.
#[derive(Clone, Debug)]
pub(crate) struct ExperienceTable {
    roster: PlayerClasses,
    rows: Arc<[[u32; 9]]>,
}

impl ExperienceTable {
    #[cfg(test)]
    pub(crate) fn parse(bytes: &[u8]) -> io::Result<Self> {
        Self::parse_for(bytes, PlayerClasses::Legacy)
    }

    pub(crate) fn parse_for(bytes: &[u8], roster: PlayerClasses) -> io::Result<Self> {
        let stride = roster.experience_stride();
        let (_, records) = table_records(bytes, "experience.bin", stride)?;
        let rows: Vec<_> = records.chunks_exact(stride).map(|row| {
            let mut words = [0; 9];
            for (dest, word) in words.iter_mut().zip(row.chunks_exact(4)) {
                *dest = u32::from_le_bytes(word.try_into().expect("four bytes"));
            }
            words
        }).collect();
        if rows.len() < 2 {
            return Err(invalid("experience.bin has no level rows"));
        }
        Ok(Self { rows: rows.into(), roster })
    }

    /// Rows as legacy Experience.bin holds them (fixtures).
    pub(crate) fn from_rows(rows: Vec<[u32; 8]>) -> Self {
        let rows: Arc<[[u32; 9]]> = rows.into_iter().map(|row| {
            let mut words = [0; 9];
            words[..8].copy_from_slice(&row);
            words
        }).collect();
        Self { rows, roster: PlayerClasses::Legacy }
    }

    fn class(&self, class: i32) -> usize {
        if (class as usize) < self.roster.count() { class as usize } else { 0 }
    }

    /// Experience ratio for the level.
    pub(crate) fn exp_ratio(&self, level: i32) -> u32 {
        if level <= 0 {
            return self.rows[0][self.roster.count()];
        }
        if level as u32 > self.rows[0][0] {
            return 0;
        }
        self.rows.get(level as usize + 1).map_or(0, |row| row[self.roster.count()])
    }

    /// Experience threshold for the class and level.
    pub(crate) fn line_level(&self, class: i32, level: i32) -> u32 {
        self.rows.get((level + 1) as usize).map_or(0, |row| row[self.class(class)])
    }

    /// Maximum level for the class.
    pub(crate) fn max_level(&self, class: i32) -> i32 {
        self.rows[0][self.class(class)] as i32
    }

    /// Experience total at the class's last level, the most a player can hold.
    pub(crate) fn max_experience(&self, class: i32) -> u32 {
        self.line_level(class, self.max_level(class) - 1)
    }

    /// Find the level reached at the given experience total.
    pub(crate) fn level_from_experience(&self, class: i32, experience: u32) -> i32 {
        let class = self.class(class);
        let max = self.rows[0][class] as i32;
        let mut level = 0;
        while level < max {
            let Some(row) = self.rows.get(level as usize + 1) else { break };
            if experience < row[class] {
                break;
            }
            level += 1;
        }
        level
    }
}

/// Animation record with per-frame event flags.
#[derive(Clone, Debug)]
pub(crate) struct AnimRecord {
    pub(crate) name: [u8; 8],
    pub(crate) frames: u32,
    pub(crate) speed: i32,
    pub(crate) flags: [u8; 144],
}

impl AnimRecord {
    /// Default animation with 0x800 frames at speed 0x100.
    pub(crate) fn default_record() -> Self {
        Self { name: [0; 8], frames: 0x800, speed: 0x100, flags: [0; 144] }
    }
}

/// AnimData.d2: 256 hash buckets of records.
pub(crate) struct AnimData {
    pub(crate) roster: PlayerClasses,
    buckets: Vec<Vec<AnimRecord>>,
}

impl AnimData {
    #[cfg(test)]
    pub(crate) fn parse(bytes: &[u8]) -> io::Result<Self> {
        Self::parse_for(bytes, PlayerClasses::Legacy)
    }

    pub(crate) fn parse_for(bytes: &[u8], roster: PlayerClasses) -> io::Result<Self> {
        let mut at = 0usize;
        let mut buckets = Vec::with_capacity(256);
        for _ in 0..256 {
            let count = bytes
                .get(at..at + 4)
                .map(|b| u32::from_le_bytes(b.try_into().expect("four bytes")))
                .ok_or_else(|| invalid("animdata.d2 bucket count truncated"))? as usize;
            at += 4;
            let mut bucket = Vec::with_capacity(count);
            for _ in 0..count {
                let row = bytes
                    .get(at..at + ANIM_RECORD)
                    .ok_or_else(|| invalid("animdata.d2 record truncated"))?;
                bucket.push(AnimRecord {
                    name: row[0..8].try_into().expect("eight bytes"),
                    frames: u32::from_le_bytes(row[8..12].try_into().expect("four bytes")),
                    speed: i32::from_le_bytes(row[12..16].try_into().expect("four bytes")),
                    flags: row[16..160].try_into().expect("flag bytes"),
                });
                at += ANIM_RECORD;
            }
            buckets.push(bucket);
        }
        Ok(Self { buckets, roster })
    }

    /// Hash the uppercase byte sum and compare all eight name bytes.
    pub(crate) fn record(&self, name: &str) -> Option<&AnimRecord> {
        let upper: Vec<u8> = name.bytes().map(|b| b.to_ascii_uppercase()).collect();
        if upper.len() > 8 {
            return None;
        }
        let mut key = [0u8; 8];
        key[..upper.len()].copy_from_slice(&upper);
        let hash = upper.iter().fold(0u32, |sum, b| sum + u32::from(*b)) & 0xFF;
        self.buckets[hash as usize].iter().find(|record| record.name == key)
    }

    /// Use the default animation when the requested record is missing.
    pub(crate) fn record_or_default(&self, name: &str) -> AnimRecord {
        self.record(name).cloned().unwrap_or_else(AnimRecord::default_record)
    }

    pub(crate) fn monster_records(&self, class: &MonClass) -> Vec<AnimRecord> {
        let token = class.token();
        MONSTER_MODE_CODES.iter().enumerate().map(|(mode, code)| {
            let weapon = class.animation_weapon(mode as u32);
            self.record_or_default(&format!("{token}{code}{weapon}"))
        }).collect()
    }
}

/// Composite animation codes in monster mode order. Knockback uses the GetHit artwork.
pub(crate) const MONSTER_MODE_CODES: [&str; 16] =
    ["DT", "NU", "WL", "GH", "A1", "A2", "BL", "SC", "S1", "S2", "S3", "S4", "DD", "GH", "SQ", "RN"];

/// Two-letter codes in player animation mode order.
pub(crate) const PLAYER_MODE_CODES: [&str; 20] = [
    "DT", "NU", "WL", "RN", "GH", "TN", "TW", "A1", "A2", "BL", "SC", "TH", "KK", "S1", "S2", "S3",
    "S4", "DD", "SQ", "KB",
];
