//! Player combat in a live area. Ranged attacks consume ammunition and launch missiles that track
//! flight, collision, damage and leech. Player modes govern interruptions, death penalties, party
//! experience and level changes. Missing missile rows and hit handlers, unavailable ground item
//! tables and unsupported corpse inventory packets log `Event::Unported`.

use std::collections::{BTreeMap, BTreeSet};

use d2_gs::{d2gs_messages::s2c, skill_casts::CastPacket};

use crate::egress::frame::{Game, PlayerParts};
use crate::egress::writers::BitBuffer;
use crate::unit_timers::TimerFamily;

use crate::monster::ai::{STATE_STUNNED, UNIT_MONSTER, UNIT_PLAYER, UnitId, mode};
use crate::monster::anim::{self, AnimState, EVENT_END_ANIM, EVENT_MODE_CHANGE};
use crate::monster::damage::{self, Damage};
use crate::monster::experience;
use crate::monster::hit::{self, HitHost, apply_percent};
use crate::monster::tables::AnimRecord;
use crate::path::{DynamicPath, TargetRef, UnitKind};
use super::{Ctx, Event, STATE_DEATH_DELAY, STATE_UNINTERRUPTABLE, State, Unit, size_x, stat};
use self::skills::SkillUnit;
use crate::seed::Seed;
use crate::monster::live::EVENT_REMOVE_STATE;
use crate::monster::states::{Expire, StatList, UnitStates};

/// `CollisionMap` room index.
type RoomId = usize;

/// Cell marker for missile footprints.
pub(crate) const COLLIDE_MISSILE: u16 = 0x40;
/// Recent-hit state.
pub(crate) const STATE_JUSTHIT: u32 = 86;
// Vanilla IDs, used only when no skill table is loaded.
const STATE_SLOW_MISSILES: u32 = 87;

#[path = "combat_tables.rs"]
pub(crate) mod tables;

#[path = "skills.rs"]
pub(crate) mod skills;

#[path = "skill_cast.rs"]
pub(crate) mod skill_cast;
pub(crate) use skill_cast::MissileArgs;
#[path = "death_tail.rs"]
pub(crate) mod death_tail;
#[path = "pvp.rs"]
pub(crate) mod pvp;
#[path = "item_bridge.rs"]
pub(crate) mod item_bridge;
/// Equipment wear and the break of worn-out weapons.
#[path = "durability.rs"]
pub(crate) mod durability;
#[path = "death_damage.rs"]
pub(crate) mod death_damage;

#[path = "missile_fns.rs"]
pub(crate) mod missile_fns;
#[path = "missile_extra.rs"]
pub(crate) mod missile_extra;
#[path = "skill_miasma.rs"]
mod skill_miasma;
#[path = "skill_sigil.rs"]
mod skill_sigil;
#[path = "skill_fire.rs"]
mod skill_fire;

#[path = "skill_sor.rs"]
pub(crate) mod skill_sor;

#[path = "skill_hex.rs"]
pub(crate) mod skill_hex;
#[path = "skill_warlock_weapon.rs"]
pub(crate) mod skill_warlock_weapon;

#[path = "aura.rs"]
pub(crate) mod aura;

#[path = "skill_pal.rs"]
pub(crate) mod skill_pal;

#[path = "item_charges.rs"]
pub(crate) mod item_charges;
#[path = "item_events.rs"]
pub(crate) mod item_events;

#[path = "fog_sin.rs"]
pub(crate) mod fog_sin;
#[path = "skill_druid.rs"]
pub(crate) mod skill_druid;

#[path = "missile_druid.rs"]
pub(crate) mod missile_druid;
#[path = "skill_bar.rs"]
pub(crate) mod skill_bar;
#[path = "summon.rs"]
pub(crate) mod summon;
#[path = "warlock_events.rs"]
mod warlock_events;
#[path = "skill_base.rs"]
pub(crate) mod skill_base;
#[path = "merc_load.rs"]
pub(crate) mod merc_load;
#[path = "npc_merc.rs"]
pub(crate) mod npc_merc;
#[path = "skill_nec.rs"]
pub(crate) mod skill_nec;
#[path = "skill_demons.rs"]
pub(crate) mod skill_demons;
#[path = "skill_pet.rs"]
pub(crate) mod skill_pet;
#[path = "skill_bind.rs"]
pub(crate) mod skill_bind;
#[path = "bound_demon.rs"]
pub(crate) mod bound_demon;

#[path = "skill_ass.rs"]
pub(crate) mod skill_ass;
#[path = "poison.rs"]
pub(crate) mod poison;

#[path = "skill_ama.rs"]
pub(crate) mod skill_ama;

/// Druid form restrictions and transformed movement.
#[path = "shapeshift.rs"]
pub(crate) mod shapeshift;
#[path = "can_use.rs"]
pub(crate) mod can_use;

/// Monster skill modes and actions.
#[path = "colossal.rs"]
pub(crate) mod colossal;
#[path = "mon_skill.rs"]
pub(crate) mod mon_skill;

/// Unique monster modifiers.
#[path = "umod.rs"]
pub(crate) mod umod;

/// Player combat stat IDs.
pub(crate) mod cstat {
    pub(crate) const STATPTS: u32 = 4;
    pub(crate) const SKILL_CONCENTRATION: u32 = 164;
    pub(crate) const NEWSKILLS: u32 = 5;
    pub(crate) const MANA: u32 = 8;
    pub(crate) const MAXMANA: u32 = 9;
    pub(crate) const STAMINA: u32 = 10;
    pub(crate) const MAXSTAMINA: u32 = 11;
    pub(crate) const GOLDBANK: u32 = 15;
    pub(crate) const ITEM_MAXDAMAGE_PERCENT: u32 = 17;
    pub(crate) const ITEM_MINDAMAGE_PERCENT: u32 = 18;
    pub(crate) const MINDAMAGE: u32 = 21;
    pub(crate) const MAXDAMAGE: u32 = 22;
    pub(crate) const SECONDARY_MINDAMAGE: u32 = 23;
    pub(crate) const SECONDARY_MAXDAMAGE: u32 = 24;
    pub(crate) const DAMAGEPERCENT: u32 = 25;
    pub(crate) const MANARECOVERY: u32 = 26;
    pub(crate) const MANARECOVERYBONUS: u32 = 27;
    pub(crate) const NEXTEXP: u32 = 30;
    pub(crate) const FIREMINDAM: u32 = 48;
    pub(crate) const FIREMAXDAM: u32 = 49;
    pub(crate) const LIGHTMINDAM: u32 = 50;
    pub(crate) const LIGHTMAXDAM: u32 = 51;
    pub(crate) const MAGICMINDAM: u32 = 52;
    pub(crate) const MAGICMAXDAM: u32 = 53;
    pub(crate) const COLDMINDAM: u32 = 54;
    pub(crate) const COLDMAXDAM: u32 = 55;
    pub(crate) const COLDLENGTH: u32 = 56;
    pub(crate) const POISONMINDAM: u32 = 57;
    pub(crate) const POISONMAXDAM: u32 = 58;
    pub(crate) const POISONLENGTH: u32 = 59;
    pub(crate) const LIFEDRAINMINDAM: u32 = 60;
    pub(crate) const LIFEDRAINMAXDAM: u32 = 61;
    pub(crate) const MANADRAINMINDAM: u32 = 62;
    pub(crate) const MANADRAINMAXDAM: u32 = 63;
    pub(crate) const STAMDRAINMINDAM: u32 = 64;
    pub(crate) const STAMDRAINMAXDAM: u32 = 65;
    pub(crate) const STUNLENGTH: u32 = 66;
    pub(crate) const QUANTITY: u32 = 70;
    pub(crate) const DURABILITY: u32 = 72;
    pub(crate) const MAXDURABILITY: u32 = 73;
    pub(crate) const ADDCLASSSKILLS: u32 = 83;
    pub(crate) const LASTBLOCKFRAME: u32 = 95;
    pub(crate) const NONCLASSSKILL: u32 = 97;
    pub(crate) const FASTERGETHITRATE: u32 = 99;
    pub(crate) const SKILL_POISON_OVERRIDE_LENGTH: u32 = 101;
    pub(crate) const FASTERBLOCKRATE: u32 = 102;
    pub(crate) const SKILL_BYPASS_UNDEAD: u32 = 103;
    pub(crate) const SKILL_BYPASS_DEMONS: u32 = 104;
    pub(crate) const SKILL_BYPASS_BEASTS: u32 = 106;
    pub(crate) const ITEM_SINGLESKILL: u32 = 107;
    pub(crate) const ITEM_DAMAGETARGETAC: u32 = 120;
    pub(crate) const ITEM_DEMONDAMAGE_PERCENT: u32 = 121;
    pub(crate) const ITEM_UNDEADDAMAGE_PERCENT: u32 = 122;
    pub(crate) const ITEM_THROWABLE: u32 = 125;
    pub(crate) const ITEM_ELEMSKILL: u32 = 126;
    pub(crate) const ITEM_ALLSKILLS: u32 = 127;
    pub(crate) const DEADLYSTRIKE: u32 = 141;
    pub(crate) const ITEM_PIERCE: u32 = 156;
    pub(crate) const ITEM_MAGICARROW: u32 = 157;
    pub(crate) const ITEM_EXPLOSIVEARROW: u32 = 158;
    pub(crate) const ITEM_THROW_MINDAMAGE: u32 = 159;
    pub(crate) const ITEM_THROW_MAXDAMAGE: u32 = 160;
    pub(crate) const SKILL_HANDOFATHENA: u32 = 161;
    pub(crate) const SKILL_PIERCE: u32 = 166;
    pub(crate) const GOLDLOST: u32 = 175;
    pub(crate) const DAMAGE_VS_MONTYPE: u32 = 180;
    pub(crate) const ITEM_ADDSKILL_TAB: u32 = 188;
    pub(crate) const ITEM_REPLENISH_QUANTITY: u32 = 253;
    pub(crate) const FIRELENGTH: u32 = 315;
    pub(crate) const BURNINGMIN: u32 = 316;
    pub(crate) const BURNINGMAX: u32 = 317;
    pub(crate) const POISON_COUNT: u32 = 326;
    pub(crate) const DAMAGE_FRAMERATE: u32 = 327;
    pub(crate) const PIERCE_IDX: u32 = 328;
    pub(crate) const PASSIVE_FIRE_MASTERY: u32 = 329;
    pub(crate) const PASSIVE_LTNG_MASTERY: u32 = 330;
    pub(crate) const PASSIVE_COLD_MASTERY: u32 = 331;
    pub(crate) const PASSIVE_POIS_MASTERY: u32 = 332;
    pub(crate) const PASSIVE_CRITICAL_STRIKE: u32 = 337;
    /// `item_bonus_tohit` .. the thrown variants (342 + kind, 345 + kind).
    pub(crate) const ITEM_BONUS: u32 = 342;
    pub(crate) const ITEM_THROWN_BONUS: u32 = 345;
    pub(crate) const PASSIVE_MAG_MASTERY: u32 = 357;
}

/// Player animation modes used in combat.
pub(crate) mod pmode {
    pub(crate) const DEATH: u32 = 0;
    pub(crate) const NEUTRAL: u32 = 1;
    pub(crate) const WALK: u32 = 2;
    pub(crate) const RUN: u32 = 3;
    pub(crate) const GETHIT: u32 = 4;
    pub(crate) const TOWN_NEUTRAL: u32 = 5;
    pub(crate) const TOWN_WALK: u32 = 6;
    pub(crate) const ATTACK1: u32 = 7;
    pub(crate) const ATTACK2: u32 = 8;
    pub(crate) const BLOCK: u32 = 9;
    pub(crate) const CAST: u32 = 10;
    pub(crate) const THROW: u32 = 11;
    pub(crate) const KICK: u32 = 12;
    pub(crate) const SKILL1: u32 = 13;
    pub(crate) const SKILL2: u32 = 14;
    pub(crate) const SKILL3: u32 = 15;
    pub(crate) const SKILL4: u32 = 16;
    pub(crate) const SEQUENCE: u32 = 18;
    pub(crate) const DEAD: u32 = 17;
    pub(crate) const KNOCKBACK: u32 = 19;
}

/// Skills initiated by combat.
pub(crate) mod skill {
    pub(crate) const ATTACK: i32 = 0;
    pub(crate) const KICK: i32 = 1;
    pub(crate) const THROW: i32 = 2;
    pub(crate) const UNSUMMON: i32 = 3;
    pub(crate) const LEFT_HAND_THROW: i32 = 4;
    pub(crate) use crate::item::skill_select::SKILL_LEFT_HAND_SWING as LEFT_HAND_SWING;
}

/// Missile classes with special handling.
pub(crate) mod missile {
    pub(crate) const ARROW: usize = 0;
    pub(crate) const MAGIC_ARROW: usize = 27;
    pub(crate) const BOLT: usize = 31;
    pub(crate) const EXPLOSIVE_ARROW: usize = 41;
    pub(super) const FISSURE_CRACK: usize = 462;
    pub(super) const VOLCANO: usize = 479;
    pub(super) const ICE_CRACK: usize = 726;
}

/// Event for the level-up sound.
const LEVEL_UP_SOUND: u16 = 2;
/// Timer for item replenishment.
pub(crate) const EVENT_STAT_REGEN: u8 = 3;
/// Party ID for an unpartied player.
const NO_PARTY: u16 = 0xFFFF;
const STATE_CONCENTRATE: u32 = 15;
const STATE_CONCENTRATION: u32 = 42;
const EVENT_DO_MISSILE_ATTACK: u8 = 8;
/// `passivestat1..14`.
pub(crate) const PASSIVE_SLOTS: usize = 14;
/// Slots held by the main skills.bin record; the rest come from skills_ext.bin.
pub(crate) const MAIN_PASSIVE_SLOTS: usize = 5;
/// Carried gold limit per level.
const GOLD_PER_LEVEL: i32 = 10000;
/// Fixed stash gold limit.
const STASH_GOLD_LIMIT: i32 = 2_500_000;
/// Dodge, Avoid, Evade and skill delay states.
pub(crate) const STATE_DODGE: i32 = 65;
pub(crate) const STATE_AVOID: i32 = 66;
pub(crate) const STATE_EVADE: i32 = 68;
pub(crate) const STATE_SKILLDELAY: u32 = 121;
pub(crate) const STATE_COOLDOWN: u32 = 185;
pub(crate) const STAT_SKILL_COOLDOWN: u32 = 359;
/// Victim update event ID sent as the 0x2C sound.
const EVADE_EVENT_SOUND: u16 = 12;
/// Item type IDs.
const ITYPE_BOW: i32 = 27;
const ITYPE_CROSSBOW: i32 = 35;
const ITYPE_MISSILE_POTION: i32 = 38;
const ITYPE_BLUNT: i32 = 57;
pub(crate) const ITYPE_WEAPON: i32 = 45;
/// Overlays for life and mana leech.
const OVERLAY_LIFE_LEECH: u16 = 0x97;
const OVERLAY_MANA_LEECH: u16 = 0x98;

/// A layered stat key: `(layer << 16) | id`.
pub(crate) const fn layer(layer: i32, id: u32) -> u32 {
    ((layer as u32) << 16) | id
}

/// The `CharStats.txt` columns of one class the combat reads.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ClassLevel {
    pub(crate) minimum_casting_delay: i32,
    pub(crate) life_per_level: u8,
    pub(crate) mana_per_level: u8,
    pub(crate) stamina_per_level: u8,
    pub(crate) stat_per_level: i32,
    pub(crate) skills_per_level: i32,
    pub(crate) block_factor: i32,
    /// `WalkVelocity` (0x40) for Leap movement.
    pub(crate) walk_velocity: i32,
    /// `RunVelocity` (0x41, Charge's base velocity, the Leap transport path).
    pub(crate) run_velocity: i32,
}

/// Missile data decoded from one Missiles.txt row.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MissileRow {
    pub(crate) native: bool,
    pub(crate) flags: u32,
    pub(crate) srv_do_func: i32,
    pub(crate) srv_hit_func: i32,
    pub(crate) srv_dmg_func: i32,
    pub(crate) hit_class: i32,
    pub(crate) range: i32,
    pub(crate) lev_range: i32,
    /// Native missile formulas use the missile bytecode bank.
    pub(crate) range_calc: Option<u32>,
    pub(crate) radius_calc: Option<u32>,
    pub(crate) clt_calc1: u32,
    pub(crate) vel: i32,
    pub(crate) vel_lev: i32,
    pub(crate) max_vel: i32,
    pub(crate) accel: i32,
    pub(crate) hit_flags: u32,
    pub(crate) result_flags: i32,
    pub(crate) knockback: i32,
    pub(crate) min_damage: i32,
    pub(crate) max_damage: i32,
    pub(crate) min_lev_dam: [i32; 5],
    pub(crate) max_lev_dam: [i32; 5],
    pub(crate) dmg_sym_per_calc: i32,
    pub(crate) etype: i32,
    pub(crate) emin: i32,
    pub(crate) emax: i32,
    pub(crate) min_e_lev: [i32; 5],
    pub(crate) max_e_lev: [i32; 5],
    pub(crate) e_dmg_sym_per_calc: i32,
    pub(crate) elen: i32,
    pub(crate) e_lev_len: [i32; 3],
    pub(crate) src_damage: i32,
    pub(crate) src_miss_dmg: i32,
    pub(crate) holy: i32,
    pub(crate) activate: i32,
    pub(crate) collide_type: i32,
    /// `Collision` marks the missile's footprint independently of its hit mask.
    pub(crate) collision: bool,
    pub(crate) collide_kill: bool,
    pub(crate) collide_friend: bool,
    pub(crate) next_hit: bool,
    /// `NextDelay` (0x189) gives the duration of the recent-hit state after a NextHit strike.
    pub(crate) next_delay: i32,
    pub(crate) size: i32,
    pub(crate) to_hit: bool,
    pub(crate) always_explode: bool,
    pub(crate) skill: i32,
    pub(crate) hit_shift: i32,
    pub(crate) damage_rate: i32,
    /// `HitSubMissile1..4` (0x24).
    pub(crate) hit_sub_missile: [i32; 4],
    /// `sHitPar1` (0x4C).
    pub(crate) hit_par1: i32,
    /// `sHitPar2`, `sHitPar3` (0x50).
    pub(crate) hit_par2: i32,
    pub(crate) hit_par3: i32,
    /// `SubMissile1..3` (0x18).
    pub(crate) sub_missile: [i32; 3],
    /// `Param1..5` (0x38).
    pub(crate) param: [i32; 5],
    /// `SrvCalc1` (0x80), a misscode offset.
    pub(crate) srv_calc1: u32,
    /// `SubLoop`, `SubStart`, `SubStop` (0x180).
    pub(crate) sub_loop: bool,
    pub(crate) sub_start: i32,
    pub(crate) sub_stop: i32,
    /// `dParam1`, `dParam2` (0x78).
    pub(crate) d_param: [i32; 2],
    /// `DmgCalc1` (0x90), a misscode offset.
    pub(crate) dmg_calc1: u32,
    /// `SHitCalc1` (0x88), a misscode offset.
    pub(crate) s_hit_calc1: u32,
    /// Missile calculations read `CltParam1..5` (0x58) and `cHitPar1..3` (0x6C) through codes 5..9,
    /// 13..15 and their level variants.
    pub(crate) clt_param: [i32; 5],
    pub(crate) c_hit_par: [i32; 3],
    /// `ProgOverlay` (0x36): overlay applied by Do 29/33, Hit 7/43, and Dmg 8.
    pub(crate) prog_overlay: i32,
}

/// Skills.txt columns used in combat.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SkillRow {
    /// The formula vocabulary follows the bank that supplied this row.
    pub(crate) native: bool,
    pub(crate) always_hit: bool,
    pub(crate) flags: u32,
    pub(crate) charclass: i32,
    pub(crate) range: i32,
    pub(crate) seqinput: i32,
    pub(crate) itypea1: i32,
    pub(crate) srvdofunc: i32,
    pub(crate) etype: i32,
    /// Apply thrown item bonuses when `itypea1` is a thrown type and `range` is 2.
    pub(crate) thrown_gate: bool,
    /// Flag byte 0x08 (`TgtPlaceCheck` .. `warp`; bit 5 `usemanaondo`).
    pub(crate) flags_hi: u8,
    pub(crate) anim: i32,
    /// `monanim` (0x11) sets the default monster mode for the skill.
    pub(crate) monanim: i32,
    /// `reqlevel` (0x174), `aitype` (0x230) and `aibonus` (0x232).
    pub(crate) reqlevel: i32,
    pub(crate) aitype: i32,
    pub(crate) aibonus: i32,
    pub(crate) seqnum: i32,
    /// `seqtrans` 10 (Cast) makes a sequence use the cast rate.
    pub(crate) seqtrans: i32,
    /// `weapsel` selects the active arm when dual wielding.
    pub(crate) weapsel: i32,
    pub(crate) srvstfunc: i32,
    /// Native handler for ending an active skill, including interrupted spins.
    pub(crate) srvstopfunc: i32,
    pub(crate) srvmissile: [i32; 4],
    pub(crate) auralencalc: i32,
    pub(crate) aurarangecalc: i32,
    pub(crate) aurastatcalc: [i32; 6],
    /// `aurafilter`, `aurastat[0]`, `aurastate` and `auratargetstate`.
    pub(crate) aurafilter: i32,
    pub(crate) aurastat0: i32,
    pub(crate) aurastate: i32,
    pub(crate) auratargetstate: i32,
    pub(crate) passivestate: i32,
    pub(crate) passiveitype: i32,
    /// `stsound` (0xFC): the skill start sound.
    pub(crate) stsound: i32,
    /// `summon` and `pettype`.
    pub(crate) summon: i32,
    pub(crate) pettype: i32,
    pub(crate) passivestat: [i32; PASSIVE_SLOTS],
    pub(crate) passivecalc: [i32; PASSIVE_SLOTS],
    pub(crate) petmax: i32,
    /// `sumskill[5]` (0xC4) and `sumskcalc[5]` (0xD0): the summon's skills and their level calcs.
    pub(crate) sumskill: [i32; 5],
    pub(crate) sumskcalc: [i32; 5],
    pub(crate) calc: [i32; 10],
    pub(crate) param: [i32; 20],
    pub(crate) skpoints: i32,
    pub(crate) minmana: i16,
    pub(crate) manashift: i16,
    pub(crate) mana: i16,
    pub(crate) lvlmana: i16,
    /// `attackrank` at byte 0x18E.
    pub(crate) attackrank: u8,
    /// Collision selector checked before the skill starts.
    pub(crate) line_of_sight: u8,
    /// Classic shared delay or native per-skill cooldown.
    pub(crate) delay: i32,
    pub(crate) global_delay: i32,
    pub(crate) to_hit: i32,
    pub(crate) lev_to_hit: i32,
    pub(crate) to_hit_calc: i32,
    pub(crate) hit_shift: i32,
    pub(crate) src_dam: i32,
    pub(crate) min_dam: i32,
    pub(crate) max_dam: i32,
    pub(crate) min_lev_dam: [i32; 5],
    pub(crate) max_lev_dam: [i32; 5],
    pub(crate) dmg_sym_per_calc: i32,
    pub(crate) emin: i32,
    pub(crate) emax: i32,
    pub(crate) e_min_lev: [i32; 5],
    pub(crate) e_max_lev: [i32; 5],
    pub(crate) e_dmg_sym_per_calc: i32,
    pub(crate) elen: i32,
    pub(crate) e_lev_len: [i32; 3],
    pub(crate) e_len_sym_per_calc: i32,
    /// `aurastat[6]` (0x54).
    pub(crate) aurastat: [i32; 6],
    /// `auraevent[3]` (0x84) and `auraeventfunc[3]` (0x8A).
    pub(crate) auraevent: [i32; 3],
    pub(crate) auraeventfunc: [i32; 3],
    /// Native fourth event slot, used for effects that run on installation.
    pub(crate) auraevent4: Option<(i32, i32)>,
    /// Target, progressive and client overlays.
    pub(crate) tgtoverlay: i32,
    pub(crate) prgoverlay: i32,
    pub(crate) cltoverlaya: i32,
    /// `srvoverlay` (0x4E).
    pub(crate) srvoverlay: i32,
    /// `perdelay` (0x128), a skillscode offset.
    pub(crate) perdelay: i32,
    /// `ResultFlags` (0x12E), `HitFlags` (0x130), `HitClass` (0x134).
    pub(crate) result_flags: i32,
    pub(crate) hit_flags: i32,
    pub(crate) hit_class: i32,
    /// `startmana` (0x184).
    pub(crate) startmana: i16,
    /// `srvprgfunc[3]` (0x30), `prgcalc[3]` (0x38) and `prgdam` (0x44): the charge-up columns.
    pub(crate) srvprgfunc: [i32; 3],
    pub(crate) prgcalc: [i32; 3],
    pub(crate) prgdam: i32,
    /// Number to spend from each active stack on a native finishing hit.
    pub(crate) prgchargesconsumed: i32,
    /// `summode` (0xBF), `sumumod` (0xE4) and `sumoverlay` (0xE6).
    pub(crate) summode: i32,
    pub(crate) sumumod: i32,
    pub(crate) sumoverlay: i32,
    /// Form restrictions use `restrict` (0x228) and `state[3]` (0x22A).
    pub(crate) restrict: i32,
    pub(crate) restrict_states: [i32; 3],
    /// Monster item effects use `ItemTarget` (0x120) and `ItemEffect` (0x16A).
    pub(crate) item_target: u8,
    pub(crate) item_effect: i16,
    /// `skilldesc` selects the skill page and description missiles in skilldesc.bin.
    pub(crate) skilldesc: i16,
    pub(crate) skill_page: i8,
    pub(crate) descmissile: [Option<i16>; 3],
}

impl SkillRow {
    /// `decquant` (flag bit 0).
    pub(crate) fn decquant(&self) -> bool {
        self.flags & 1 != 0
    }
    /// `passive` (flag bit 4).
    pub(crate) fn passive(&self) -> bool {
        self.flags & 0x10 != 0
    }
    /// `InTown` (flag bit 8).
    pub(crate) fn in_town(&self) -> bool {
        self.flags & 0x100 != 0
    }
    /// `Kick` (flag bit 9).
    pub(crate) fn kick(&self) -> bool {
        self.flags & 0x200 != 0
    }
    /// `aura` (flag bit 5).
    pub(crate) fn aura(&self) -> bool {
        self.flags & 0x20 != 0
    }
    /// `periodic` (flag bit 6).
    pub(crate) fn periodic(&self) -> bool {
        self.flags & 0x40 != 0
    }
    /// `progressive` (flag bit 2): the charge-up skills.
    pub(crate) fn progressive(&self) -> bool {
        self.flags & 4 != 0
    }
    /// `finishing` (flag bit 3).
    pub(crate) fn finishing(&self) -> bool {
        self.flags & 8 != 0
    }
    /// `prgstack` (flag bit 7): a release runs every lower charge's function first.
    pub(crate) fn prgstack(&self) -> bool {
        self.flags & 0x80 != 0
    }
    /// `immediate` (flag bit 15): the aura casts its do function on select.
    pub(crate) fn immediate(&self) -> bool {
        self.flags & 0x8000 != 0
    }
    /// `usemanaondo` (flag bit 37).
    pub(crate) fn use_mana_on_do(&self) -> bool {
        self.flags_hi & 0x20 != 0
    }
    /// `durability` (flag bit 18): the skill wears the weapon; its mode end runs the weapon
    /// upkeep.
    pub(crate) fn durability(&self) -> bool {
        self.flags & (1 << 18) != 0
    }
    /// Use attack speed in modes that defer rate selection to the current skill.
    pub(crate) fn use_attack_rate(&self) -> bool {
        self.flags & (1 << 19) != 0
    }
    /// Targeting objects or items requires `TargetItem` (byte 3, bit 3, overall bit 27).
    pub(crate) fn target_item(&self) -> bool {
        self.flags & (1 << 27) != 0
    }
}

/// The installed rows of the player combat.
#[derive(Clone, Debug, Default)]
pub(crate) struct CombatRules {
    /// `CharStats.txt` per player class.
    pub(crate) classes: Vec<ClassLevel>,
    /// `DifficultyLevels.txt` `LifeStealDivisor`, `ManaStealDivisor` of the game's difficulty.
    pub(crate) steal_divisor: (i32, i32),
    /// `DifficultyLevels.txt` `DeathExpPenalty`.
    pub(crate) death_exp_penalty: i32,
    /// DifficultyLevels.txt boss damage percentage for hirelings.
    pub(crate) hireable_boss_damage_percent: i32,
    /// The AnimData records per class: `GH`, `BL`, `DT` (HTH).
    pub(crate) gethit: Vec<AnimRecord>,
    pub(crate) block: Vec<AnimRecord>,
    pub(crate) death: Vec<AnimRecord>,
    pub(crate) missiles: Vec<MissileRow>,
    pub(crate) skills: std::sync::Arc<Vec<SkillRow>>,
    /// Native levels that prohibit Town Portal, indexed by level ID.
    pub(crate) prevent_town_portal: Vec<bool>,
    /// Compiled skills.txt expressions in skillscode.bin.
    pub(crate) skill_code: std::sync::Arc<Vec<u8>>,
    /// Compiled missiles.txt expressions in misscode.bin.
    pub(crate) miss_code: std::sync::Arc<Vec<u8>>,
    /// The Sorceress tables (`skill_sor`).
    pub(crate) sorc: skill_sor::SorcRules,
    /// ItemStatCost direct flag and maximum stat for aura effects.
    pub(crate) aura_stats: std::sync::Arc<Vec<aura::AuraStat>>,
    /// Druid forms and active state handlers.
    pub(crate) druid: skill_druid::DruidRules,
    pub(crate) summon: summon::SummonRules,
    /// The monster skill tables (`mon_skill`).
    pub(crate) monskill: mon_skill::MonSkillRules,
    /// Overlay.txt row count. None accepts every ID.
    pub(crate) overlay_count: Option<u32>,
}

/// Items.txt columns of an equipped class.
#[allow(dead_code)]
#[derive(Clone, Debug, Default)]
pub(crate) struct WeaponProfile {
    pub(crate) class: i32,
    pub(crate) item_type: i32,
    pub(crate) hit_class: u8,
    pub(crate) wclass: String,
    /// Items.txt two-handed animation class (`2handedwclass`).
    pub(crate) wclass2: String,
    pub(crate) wsm: i32,
    pub(crate) range_adder: u8,
    pub(crate) str_bonus: i32,
    pub(crate) dex_bonus: i32,
    pub(crate) two_handed: bool,
    pub(crate) one_or_two_handed: bool,
    /// `ItemTypes.txt` `Throwable` of the item's type.
    pub(crate) throwable: bool,
    /// Items.txt `component`.
    pub(crate) component: u8,
    /// ItemTypes.txt Reload and ReEquip flags.
    pub(crate) reload: bool,
    pub(crate) reequip: bool,
    pub(crate) stackable: bool,
    pub(crate) max_stack: i32,
    pub(crate) missile_type: i32,
    pub(crate) min_dam: i32,
    pub(crate) max_dam: i32,
    pub(crate) min_dam2: i32,
    pub(crate) max_dam2: i32,
    pub(crate) min_mis_dam: i32,
    pub(crate) max_mis_dam: i32,
    /// All item types matching the class.
    pub(crate) types: Vec<i32>,
}

impl WeaponProfile {
    pub(crate) fn is_a(&self, item_type: i32) -> bool {
        self.types.contains(&item_type)
    }
}

/// An equipped item: its guid, Items.txt columns and own stats (quantity, durability, ...).
#[derive(Clone, Debug, Default)]
pub(crate) struct Equipped {
    pub(crate) guid: u32,
    pub(crate) profile: WeaponProfile,
    pub(crate) stats: BTreeMap<u32, i32>,
    /// Item quality (2 normal, 4..=9 magic or better).
    pub(crate) quality: i32,
    /// Broken item flag.
    pub(crate) broken: bool,
    /// Disabled item flag.
    pub(crate) disabled: bool,
}

impl Equipped {
    pub(crate) fn stat(&self, id: u32) -> i32 {
        self.stats.get(&id).copied().unwrap_or(0)
    }

    pub(crate) fn usable(&self) -> bool {
        !self.broken && !self.disabled
    }
}

/// Player weapon animation tokens in frame bonus table order.
pub(crate) const WEAPON_CLASSES: [&str; 14] =
    ["HTH", "BOW", "1HS", "1HT", "STF", "2HS", "2HT", "XBW", "1JS", "1JT", "1SS", "1ST", "HT1", "HT2"];

/// The physical right (grid 4) and left (grid 5) slots and their shared animation records.
/// The drawn weapon can occupy either slot.
#[derive(Clone, Debug)]
pub(crate) struct Arms {
    pub(crate) weapon: Option<Equipped>,
    pub(crate) other: Option<Equipped>,
    /// `{CLASS}A1{wclass}` and `{CLASS}TH{wclass}`.
    pub(crate) attack: AnimRecord,
    pub(crate) throw: AnimRecord,
    /// `{CLASS}SC{wclass}`, `{CLASS}SQ{wclass}` (absent from AnimData.d2: the default record) and
    /// `{CLASS}S1{wclass}`.
    pub(crate) cast: AnimRecord,
    pub(crate) sequence: AnimRecord,
    pub(crate) skill1: AnimRecord,
    /// `{CLASS}KK{wclass}` and `{CLASS}S2{wclass}` for kicks and traps.
    pub(crate) kick: AnimRecord,
    pub(crate) skill2: AnimRecord,
    /// Kicks use the base damage of the item in the feet slot, even when broken.
    pub(crate) boots: Option<Equipped>,
    /// Index of the weapon's animation class in [`WEAPON_CLASSES`].
    pub(crate) weapon_anim_class: u32,
    /// Unbroken reload candidates in inventory order.
    pub(crate) reserve: Vec<Equipped>,
    /// Weapon GUID for re-equipping after a throw when no loot inventory is attached.
    pub(crate) reequip_weapon: Option<u32>,
}

impl Arms {
    /// Keep the quiver in its physical slot for quantity changes and reloads.
    fn drawn_bow(&self) -> Option<&Equipped> {
        if !matches!(self.weapon_anim_class, 1 | 7) {
            return None;
        }
        self.weapon.iter().chain(&self.other)
            .find(|w| !w.broken && (w.profile.is_a(ITYPE_BOW) || w.profile.is_a(ITYPE_CROSSBOW)))
    }
}

impl Default for Arms {
    fn default() -> Self {
        Self {
            weapon: None,
            other: None,
            attack: AnimRecord::default_record(),
            throw: AnimRecord::default_record(),
            cast: AnimRecord::default_record(),
            sequence: AnimRecord::default_record(),
            skill1: AnimRecord::default_record(),
            kick: AnimRecord::default_record(),
            skill2: AnimRecord::default_record(),
            boots: None,
            weapon_anim_class: 0,
            reserve: Vec::new(),
            reequip_weapon: None,
        }
    }
}

/// Check grids 4 and 5. A versatile Barbarian weapon counts as one-handed alongside another item
/// and two-handed alone. Other two-handed items give 2. Otherwise return -1.
pub(crate) fn weapon_handedness(class: i32, weapon: Option<&WeaponProfile>, other: Option<&WeaponProfile>) -> i32 {
    const BARBARIAN: i32 = 4;
    let either = |item: &WeaponProfile| class == BARBARIAN && item.one_or_two_handed;
    match (weapon, other) {
        (Some(a), Some(b)) => {
            if either(a) || either(b) {
                1
            } else if a.two_handed || b.two_handed {
                2
            } else {
                -1
            }
        }
        (Some(item), None) | (None, Some(item)) if item.two_handed || either(item) => 2,
        _ => -1,
    }
}

/// Copy each nonzero damage column to the item's stats. One-handed bounds use 21/22, two-handed
/// bounds use 23/24 and throwable missile bounds use 159/160.
pub(crate) fn weapon_damage_stats(profile: &WeaponProfile) -> Vec<(u32, i32)> {
    let mut columns = vec![
        (cstat::MINDAMAGE, profile.min_dam),
        (cstat::MAXDAMAGE, profile.max_dam),
        (cstat::SECONDARY_MINDAMAGE, profile.min_dam2),
        (cstat::SECONDARY_MAXDAMAGE, profile.max_dam2),
    ];
    if profile.throwable {
        columns.extend([(cstat::ITEM_THROW_MINDAMAGE, profile.min_mis_dam), (cstat::ITEM_THROW_MAXDAMAGE, profile.max_mis_dam)]);
    }
    columns.retain(|&(_, v)| v != 0);
    columns
}

/// One missile in flight.
#[derive(Clone, Debug)]
pub(super) struct Flight {
    pub(super) owner: UnitId,
    missile: usize,
    seed: Seed,
    fixed: (u32, u32),
    direction: (i32, i32),
    velocity: i32,
    max_velocity: i32,
    acceleration: i32,
    acceleration_counter: i32,
    remaining: i32,
    /// Native area of effect, fixed when the missile is created.
    pub(crate) radius: i32,
    activation: i32,
    saved: Vec<(i32, i32)>,
    /// Last unit contacted, initially the owner.
    last_contact: Option<UnitId>,
    /// Room holding the missile in its unit list.
    pub(super) room: Option<RoomId>,
    /// Logical launch room when several standalone rooms share collision grid zero.
    standalone_room: u32,
    /// Path flag 1 enables room transfers and survives retargeting and waypoint changes.
    pub(super) check_room: bool,
    /// Insertion order shared with all other units in the room.
    pub(super) room_link: u64,
    /// Damage stats attached to the missile.
    stats: BTreeMap<u32, i32>,
    /// Missile unit flags 1 (weapon damage) and 2.
    unit_flags: u32,
    /// Skill bonus to the missile's hit chance.
    tohit: i32,
    weapon_copy: Option<Box<skill_warlock_weapon::WeaponCopy>>,
    /// Source skill and level.
    skill: i32,
    level: i32,
    /// Path flag 8 records a cell change on the last step.
    moved: bool,
    /// Total duration. Subtract the current frame to get the remaining lifetime.
    total: i32,
    /// Missile target coordinates.
    target_xy: (i32, i32),
    /// SP1 starts at launch after a (+1, +1) nudge for moving missiles aimed at their own cell. A
    /// direct path to a unit replaces it with a target position snapshot.
    sp1: (i32, i32),
    /// Unit tracked by the dynamic path after launch or retargeting.
    target: Option<UnitId>,
    /// Path waypoints and next index, including Blessed Hammer's circular path.
    path: Option<(Vec<(i32, i32)>, usize)>,
    /// Graphics frame in 8.8 units. Flag 0x200 supplies the initial frame. Function 5 can change
    /// it, but the server does not advance it automatically.
    gfx: i32,
}

impl Flight {
    /// Only LastCollide missiles exclude the previous contact, initially their owner.
    fn repeats_contact(&self, row: &MissileRow, unit: UnitId) -> bool {
        row.flags & 1 != 0 && self.last_contact == Some(unit)
    }

    /// Only a valid direct path can arm room transfers from SP1. The path stores both
    /// coordinates as unsigned words, even when a skill supplies signed offsets.
    fn record_direct_path(&mut self, map: &crate::path::CollisionMap) -> bool {
        let (x, y) = (i32::from(self.sp1.0 as u16), i32::from(self.sp1.1 as u16));
        let here = cell(self.fixed);
        if x == 0 || y == 0 || (here.0 - x).abs() >= 100 || (here.1 - y).abs() >= 100 {
            return false;
        }
        self.check_room |= !map.room_contains(self.room, x, y);
        true
    }

    /// Moving paths and these ground effects occupy their width before their first timer.
    fn has_path_footprint(&self, row: &MissileRow, native_d2r: bool) -> bool {
        row.collision && (self.velocity != 0
            || matches!(self.missile, missile::FISSURE_CRACK | missile::VOLCANO)
            || native_d2r && row.native && self.missile == missile::ICE_CRACK)
    }

    /// Cold Fissure, Fire Twisters and Colossal Volcano can overlap on one
    /// victim. Volcano's controller and its fire pools share the casting skill.
    fn uses_native_next_hit(&self) -> bool {
        matches!(self.skill, 406 | 412 | 413) || skill_fire::uses_next_hit(self)
    }

    fn stat(&self, id: u32) -> i32 {
        self.stats.get(&id).copied().unwrap_or(0)
    }
}

fn missile_owner(st: &State, owner: UnitId) -> Option<&Unit> {
    registered_actor(st, owner)
}

/// Detached players and freed summons can leave slots behind. Death alone
/// does not unregister a monster.
pub(super) fn registered_actor(st: &State, id: UnitId) -> Option<&Unit> {
    let unit = st.units.get(id as usize)?;
    if st.combat.summon.freed.contains(&id) {
        return None;
    }
    match unit.kind {
        UNIT_PLAYER if unit.client.is_some() => Some(unit),
        UNIT_MONSTER => Some(unit),
        _ => None,
    }
}

/// Snapshot the supplied flight, which may be partway through a step.
/// The owner need only be registered, even outside the recipient's view.
pub(super) fn missile_assignment(st: &State, flight: &Flight) -> Option<s2c::Missile> {
    const CLIENT_SEND: u32 = 1 << 5;
    let owner = missile_owner(st, flight.owner)?;
    let row = st.combat.rules.as_ref()?.missiles.get(flight.missile)?;
    if row.flags & CLIENT_SEND == 0 {
        return None;
    }
    let (x, y) = cell(flight.fixed);
    let (first_x, first_y) = if flight.velocity != 0 {
        (i32::from(flight.sp1.0 as u16), i32::from(flight.sp1.1 as u16))
    } else {
        (0, 0)
    };
    Some(s2c::Missile {
        zero_01: 0,
        missile: flight.missile as u16,
        x,
        y,
        first_x,
        first_y,
        current_frame: flight.remaining.clamp(-0x8000, 0x7fff) as i16,
        unit_type: owner.kind as u8,
        unit_id: owner.guid as i32,
        level: flight.level as u8,
        pierce: flight.stat(cstat::PIERCE_IDX) as u8,
    })
}

/// Eligible assignments with their link stamps for the room's mixed unit list.
pub(crate) fn room_missiles(st: &State, room: RoomId) -> impl Iterator<Item = (u64, s2c::Missile)> {
    st.combat.flights.values()
        .filter(move |flight| flight.room == Some(room))
        .filter_map(move |flight| Some((flight.room_link, missile_assignment(st, flight)?)))
}

/// Why a missile left the game.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Retire {
    /// Range exhausted, triggering a forced hit without a target.
    Expired,
    /// Missile barrier, triggering a forced hit without a target.
    Wall,
    /// The path left every room of the area.
    RoomBoundary,
    /// The current room was freed without running an impact or saving the flight.
    RoomRetired,
    /// Town restrictions remove the flight before its next action, without an impact.
    Town,
    /// Contact with a unit removed the missile. Includes the roll outcome.
    Hit { target: UnitId, landed: bool },
}

/// What the missiles and ammunition did, for assertions next to the wire.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum MissileEvent {
    Launch { frame: u32, guid: u32, owner: UnitId, missile: usize, quantity: i32, aim: (i32, i32) },
    Retire { frame: u32, guid: u32, cell: (i32, i32), why: Retire },
    /// No ammunition was available.
    Empty { frame: u32, owner: UnitId },
    /// The missile entered another room of the area.
    Room { frame: u32, guid: u32, room: RoomId },
    /// Replenishment added one to the stack.
    Replenish { frame: u32, item: u32, quantity: i32 },
    /// Experience and gold lost on death.
    DeathPenalty { frame: u32, unit: UnitId, experience: i32, gold: i32 },
}

/// What one player's room visit sends this frame beyond the mode message.
#[derive(Clone, Copy, Debug, Default)]
struct Visit {
    /// Equipment stat and item state updates (0x47 and 0x48).
    refresh: bool,
    sound: Option<u16>,
    /// The specialized level update (owner 0x1D, others 0x20).
    level: Option<i32>,
}

/// A client's view of another player, including GUID, party status and relation flags.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ListEntry {
    pub(crate) guid: u32,
    pub(crate) is_partied: u16,
    pub(crate) relationship_flags: u32,
}

/// The combat state of the area.
#[derive(Clone, Debug)]
pub(crate) struct CombatState {
    /// `None` keeps the player-side extensions off (no class rows installed).
    pub(crate) rules: Option<CombatRules>,
    pub(crate) arms: BTreeMap<UnitId, Arms>,
    /// Players with an equipped shield.
    pub(crate) shields: Vec<UnitId>,
    /// Left and right skills selected by 0x3C, defaulting to Attack.
    pub(crate) left_skill: BTreeMap<UnitId, i32>,
    pub(crate) right_skill: BTreeMap<UnitId, i32>,
    /// Base skill levels beyond the default skills (level 1).
    pub(crate) skill_levels: BTreeMap<UnitId, BTreeMap<i32, i32>>,
    /// Skill currently in use.
    pub(crate) current_skill: BTreeMap<UnitId, i32>,
    /// Skill ID and owning item GUID for the active charged skill.
    pub(crate) current_owner: BTreeMap<UnitId, (i32, u32)>,
    /// Players whose current mode runs a missile do function.
    ranged: BTreeSet<UnitId>,
    /// Whether the skill action already ran in this mode.
    pub(crate) do_done: BTreeSet<UnitId>,
    /// Current skill parameters for Strafe and Fend store remaining hits, target type and GUID.
    pub(crate) skill_params: BTreeMap<UnitId, [i32; 3]>,
    /// Whole sequence frame supplied by the attack event.
    pub(crate) seq_data: BTreeMap<UnitId, i32>,
    /// Dodge and Avoid set skill flag 4 to send the cast to the owner too.
    pub(crate) cast_to_owner: BTreeSet<UnitId>,
    /// Players whose paths are stepped by knockback or Charge instead of ordinary walking.
    pub(crate) knockback: BTreeSet<UnitId>,
    /// Players whose combat path ended this frame (write back the final position once).
    pub(crate) knockback_ended: BTreeSet<UnitId>,
    /// Items broken this frame, keyed by frame, owner and item GUID.
    pub(crate) broken: Vec<(u32, UnitId, u32)>,
    /// Missiles, summons and spawned monsters draw their seeds from the shared game stream.
    /// Standalone areas own a separate stream.
    pub(crate) game_seed: crate::seed::streams::GameStream,
    /// The missile GUID counter.
    pub(crate) missile_counter: u32,
    pub(super) flights: BTreeMap<u32, Flight>,
    /// Native NextHit is shared across casters of the same skill.
    native_next_hit: BTreeMap<(i32, UnitId), u32>,
    /// Direct client sends of this frame (0x3E, 0x75, 0x5A), queued after the timer dispatch.
    pub(crate) direct: Vec<(usize, Vec<u8>)>,
    /// Owner stat changes for each client this frame.
    changed: Vec<(usize, Vec<(u16, u32)>)>,
    /// Snapshot each player's changed stat IDs before client updates. Every recipient sees the same
    /// list until the frame ends, regardless of update order.
    pub(crate) frame_changed: BTreeMap<usize, Vec<u16>>,
    visits: BTreeMap<UnitId, Visit>,
    /// Only the last overlay requested this frame is sent. Clear it after the room update.
    pub(crate) overlays: BTreeMap<UnitId, u16>,
    /// Party ID by player.
    pub(crate) parties: BTreeMap<UnitId, u16>,
    /// Party members in reverse join order.
    pub(crate) party_lists: BTreeMap<u16, Vec<UnitId>>,
    /// Last party updates sent to each player, keyed within the cache by ally GUID.
    pub(super) party_life: BTreeMap<UnitId, crate::character::party_automap::PartyLifeCache>,
    /// Host party lists in reverse join order. When present they override synchronization order.
    pub(crate) party_order: Option<Vec<(u16, Vec<u32>)>>,
    /// Each client's player list.
    pub(crate) player_lists: BTreeMap<UnitId, Vec<ListEntry>>,
    /// Player character names.
    pub(crate) names: BTreeMap<UnitId, Vec<u8>>,
    /// Players with the hardcore file flag.
    pub(crate) hardcore: BTreeSet<UnitId>,
    /// Gold carried (`PlayerVitals::gold`).
    pub(crate) gold: BTreeMap<UnitId, i32>,
    /// Experience lost on death.
    pub(crate) exp_loss: BTreeMap<UnitId, i32>,
    pub(crate) events: Vec<MissileEvent>,
    /// Removed ammunition or throwable stacks.
    pub(crate) reloads: Vec<skill_cast::Reload>,
    /// Player corpses, oldest first.
    pub(crate) corpses: Vec<death_tail::Corpse>,
    /// Corpse GUIDs awaiting insertion into the client's list.
    pub(crate) new_corpses: Vec<(UnitId, u32)>,
    /// Shared player GUID counter used when creating corpses.
    pub(crate) player_guids: Option<std::sync::Arc<std::sync::atomic::AtomicU32>>,
    /// Shared monster GUID counter used by summons.
    pub(crate) unit_guids: Option<crate::unit_guids::UnitGuids>,
    /// Players whose gold the area changed (written back to the client).
    pub(crate) gold_changed: BTreeSet<UnitId>,
    /// The save and town-warp requests for the host.
    pub(crate) death: death_tail::DeathRequests,
    /// Area level used to select the resurrection town.
    pub(crate) level_id: i32,
    /// The Sorceress state (`skill_sor`).
    pub(crate) sorc: skill_sor::SorcState,
    /// The Paladin state (`skill_pal`).
    pub(crate) pal: skill_pal::PalState,
    pub(crate) druid: skill_druid::DruidState,
    /// The Barbarian state (`skill_bar`).
    pub(crate) barb: skill_bar::BarbState,
    /// The Assassin state (`skill_ass`).
    pub(crate) ass: skill_ass::AssState,
    pub(crate) summon: summon::SummonState,
    warlock: warlock_events::WarlockEvents,
    /// The monster skill lists (`mon_skill`).
    pub(crate) monskill: mon_skill::MonSkillState,
    /// The Necromancer steps (`skill_nec`).
    pub(crate) nec_log: Vec<skill_nec::NecEvent>,
    /// The loaded hireling (`merc_load`).
    pub(crate) merc: merc_load::MercState,
    /// Amazon missile steps (`skill_ama`).
    pub(crate) ama_log: Vec<skill_ama::AmaEvent>,
    /// The host resolves player object interactions in the same pass as other casts.
    pub(crate) ordered_object_casts: bool,
    /// Casts requiring the host's inventory or world state, in action order.
    pub(crate) world_skill_uses: Vec<(usize, skill_base::WorldSkillUse)>,
    /// The AnimData records the arms of a player rebuild from after an item move
    /// (`item_bridge::sync_arms`); `None` keeps the installed records.
    pub(crate) player_anim: Option<item_bridge::PlayerAnim>,
    /// Parent missile GUID for sub-missiles that inherit damage through `SrcMissDmg`.
    pub(crate) source_missile: Option<u32>,
    /// Player currently releasing weapon missiles, for per-missile `domissileattack` dispatch.
    weapon_missile_owner: Option<UnitId>,
    /// Extra missile server function log and portal-flag state (`missile_extra`).
    pub(crate) extra: missile_extra::ExtraMissileState,
}

impl super::Area {
    /// Room teardown runs outside timer dispatch. Use the path's current global room,
    /// even if the owner has moved to another act or has already been freed.
    pub(crate) fn free_room_missiles(&mut self, room: RoomId, frame: u32) {
        let combat = &mut self.st.combat;
        combat.flights.retain(|&guid, flight| {
            if flight.room != Some(room) {
                return true;
            }
            let at = cell(flight.fixed);
            if let Some(row) = combat.rules.as_ref().and_then(|rules| rules.missiles.get(flight.missile))
                && row.collision
            {
                self.st.map.remove_width(flight.room, at.0, at.1, row.size, COLLIDE_MISSILE);
            }
            if let Some(quests) = self.st.quests.as_mut() {
                quests.units.remove(&crate::quest::UnitRef { unit_type: crate::quest::unit::MISSILE, guid });
            }
            self.timers.remove_unit(TimerFamily::Missile, &guid);
            combat.events.push(MissileEvent::Retire { frame, guid, cell: at, why: Retire::RoomRetired });
            false
        });
    }
}

impl CombatState {
    /// A basic melee swing replaces any ranged or item-owned cast.
    pub(super) fn select_melee_attack(&mut self, player: UnitId) {
        self.current_skill.insert(player, skill::ATTACK);
        self.current_owner.remove(&player);
        self.ranged.remove(&player);
        self.do_done.remove(&player);
        self.seq_data.remove(&player);
        self.cast_to_owner.remove(&player);
    }

    /// Quest effects store the destination object's GUID separately from the flight path.
    pub(crate) fn set_missile_target_x(&mut self, guid: u32, value: u32) {
        if let Some(flight) = self.flights.get_mut(&guid) {
            flight.target_xy.0 = value as i32;
        }
    }

    /// Resolve a live missile's room and SP1 for queued cast delivery.
    pub(super) fn flight_target(&self, guid: u32, shared_grid: bool) -> Option<(Option<u32>, (u16, u16))> {
        let flight = self.flights.get(&guid)?;
        let room = if shared_grid {
            flight.room.map(|_| flight.standalone_room)
        } else {
            flight.room.map(|r| r as u32)
        };
        Some((room, (flight.sp1.0 as u16, flight.sp1.1 as u16)))
    }

    #[cfg(test)]
    pub(crate) fn missile_target_xy(&self, guid: u32) -> Option<(i32, i32)> {
        self.flights.get(&guid).map(|flight| flight.target_xy)
    }

    /// Snapshot active Tornado (`245`) and Twister (`240`) missiles for the opt-in
    /// `ragdoll-physics` companion plugin.
    pub(crate) fn active_vortex_missiles(
        &self,
        units: &[Unit],
    ) -> Vec<d2_server_drlg::ragdoll_mod::ActiveVortex> {
        self.flights
            .iter()
            .filter(|(_, f)| matches!(f.skill, 240 | 245))
            .filter_map(|(&missile_id, f)| {
                let caster_id = units.get(f.owner as usize)?.guid;
                let (x, y) = cell(f.fixed);
                Some(d2_server_drlg::ragdoll_mod::ActiveVortex {
                    caster_id,
                    skill_id: f.skill as u16,
                    missile_id,
                    x,
                    y,
                    radius: 4,
                })
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn flight_snapshots(&self) -> Vec<FlightSnapshot> {
        self.flights
            .iter()
            .map(|(&guid, f)| FlightSnapshot {
                guid,
                missile: f.missile,
                level: f.level,
                origin: cell(f.fixed),
                sp1: f.sp1,
                velocity: f.velocity,
                total: f.total,
                remaining: f.remaining,
                activation: f.activation,
            })
            .collect()
    }
}

#[cfg(test)]
pub(crate) struct FlightSnapshot {
    pub(crate) guid: u32,
    pub(crate) missile: usize,
    pub(crate) level: i32,
    pub(crate) origin: (i32, i32),
    pub(crate) sp1: (i32, i32),
    pub(crate) velocity: i32,
    pub(crate) total: i32,
    pub(crate) remaining: i32,
    pub(crate) activation: i32,
}

impl Default for CombatState {
    fn default() -> Self {
        Self {
            rules: None,
            arms: BTreeMap::new(),
            shields: Vec::new(),
            left_skill: BTreeMap::new(),
            right_skill: BTreeMap::new(),
            skill_levels: BTreeMap::new(),
            current_skill: BTreeMap::new(),
            current_owner: BTreeMap::new(),
            ranged: BTreeSet::new(),
            do_done: BTreeSet::new(),
            skill_params: BTreeMap::new(),
            seq_data: BTreeMap::new(),
            cast_to_owner: BTreeSet::new(),
            knockback: BTreeSet::new(),
            knockback_ended: BTreeSet::new(),
            broken: Vec::new(),
            game_seed: crate::seed::streams::GameStream::new(Seed::from_words(0, 0)),
            missile_counter: 0,
            flights: BTreeMap::new(),
            native_next_hit: BTreeMap::new(),
            direct: Vec::new(),
            changed: Vec::new(),
            frame_changed: BTreeMap::new(),
            visits: BTreeMap::new(),
            overlays: BTreeMap::new(),
            parties: BTreeMap::new(),
            party_lists: BTreeMap::new(),
            party_life: BTreeMap::new(),
            party_order: None,
            player_lists: BTreeMap::new(),
            names: BTreeMap::new(),
            hardcore: BTreeSet::new(),
            gold: BTreeMap::new(),
            exp_loss: BTreeMap::new(),
            events: Vec::new(),
            reloads: Vec::new(),
            player_anim: None,
            source_missile: None,
            weapon_missile_owner: None,
            extra: missile_extra::ExtraMissileState::default(),
            corpses: Vec::new(),
            new_corpses: Vec::new(),
            player_guids: None,
            unit_guids: None,
            gold_changed: BTreeSet::new(),
            death: death_tail::DeathRequests::default(),
            level_id: 0,
            sorc: skill_sor::SorcState::default(),
            pal: skill_pal::PalState::default(),
            druid: skill_druid::DruidState::default(),
            barb: skill_bar::BarbState::default(),
            ass: skill_ass::AssState::default(),
            summon: summon::SummonState::default(),
            warlock: Default::default(),
            monskill: mon_skill::MonSkillState::default(),
            nec_log: Vec::new(),
            merc: merc_load::MercState::default(),
            ama_log: Vec::new(),
            ordered_object_casts: false,
            world_skill_uses: Vec::new(),
        }
    }
}

// ---- fixed-point flight ----

/// The subtile centre in 16.16.
pub(crate) fn center(point: (i32, i32)) -> (u32, u32) {
    (((point.0 as u32) << 16) | 0x8000, ((point.1 as u32) << 16) | 0x8000)
}

fn cell(fixed: (u32, u32)) -> (i32, i32) {
    ((fixed.0 >> 16) as i32, (fixed.1 >> 16) as i32)
}

/// Test a missile of width 1 through 3 against a positive footprint capped at 3. Combined
/// dimensions select an exact cell, diamond, box or cross. Width 1 matches [`overlaps`].
pub(crate) fn collision_overlaps(a: (i32, i32), b: (i32, i32), size: i32, width: i32) -> bool {
    if !(1..=3).contains(&width) || size <= 0 {
        return false;
    }
    let (dx, dy) = ((a.0 - b.0).abs(), (a.1 - b.1).abs());
    match size.min(3) - 1 + 3 * (width - 1) {
        0 => dx == 0 && dy == 0,
        1 | 3 => dx + dy <= 1,
        2 | 6 => dx <= 1 && dy <= 1,
        4 => dx + dy <= 2,
        5 | 7 => (dx <= 2 && dy <= 1) || (dy <= 2 && dx <= 1),
        _ => dx <= 2 && dy <= 2,
    }
}

/// Check a saved cell against the unit's collision footprint.
pub(crate) fn overlaps(a: (i32, i32), b: (i32, i32), size: i32) -> bool {
    let dx = (a.0 - b.0).abs();
    let dy = (a.1 - b.1).abs();
    match size {
        0 => false,
        1 => dx == 0 && dy == 0,
        2 => dx + dy <= 1,
        _ => dx <= 1 && dy <= 1,
    }
}

/// The outcome of one step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Motion {
    Clear,
    Wall,
    RoomBoundary,
}

/// One missile step: `velocity * 1024 >> 6` along the 12-bit direction, the step halved while
/// an axis exceeds one subtile, every entered cell saved (at most ten). A wall or barrier
/// stops the missile at the previous cell's centre. A cell outside every room ends the step.
pub(crate) fn trace(
    mask_at: impl FnMut(i32, i32) -> Option<u16>,
    fixed: &mut (u32, u32),
    saved: &mut Vec<(i32, i32)>,
    direction: (i32, i32),
    velocity: i32,
) -> Motion {
    // 32-bit int arithmetic: the products wrap.
    let scale = velocity.wrapping_mul(1024) >> 6;
    let dx = direction.0.wrapping_mul(scale) >> 12;
    let dy = direction.1.wrapping_mul(scale) >> 12;
    trace_step(mask_at, fixed, saved, (dx, dy))
}

/// Trace an explicit 16.16 step, including [`skill_pal::path_step`] for waypoint missiles.
pub(crate) fn trace_step(
    mut mask_at: impl FnMut(i32, i32) -> Option<u16>,
    fixed: &mut (u32, u32),
    saved: &mut Vec<(i32, i32)>,
    (dx, dy): (i32, i32),
) -> Motion {
    let end = (fixed.0.wrapping_add_signed(dx), fixed.1.wrapping_add_signed(dy));
    let mut step = (dx, dy);
    while step.0.abs() > 0x10000 || step.1.abs() > 0x10000 {
        step = (step.0 >> 1, step.1 >> 1);
    }
    saved.clear();
    let mut pos = *fixed;
    while cell(pos) != cell(end) {
        let next = (pos.0.wrapping_add_signed(step.0), pos.1.wrapping_add_signed(step.1));
        if cell(pos) != cell(next) {
            let (x, y) = cell(next);
            let Some(mask) = mask_at(x, y) else { return Motion::RoomBoundary };
            if mask & 5 != 0 {
                *fixed = center(cell(pos));
                return Motion::Wall;
            }
            saved.push((x, y));
            if saved.len() == 10 {
                break;
            }
        }
        pos = next;
    }
    *fixed = end;
    Motion::Clear
}

/// Compute the 12-bit direction from `origin` to `aim`.
pub(crate) fn direction(origin: (i32, i32), aim: (i32, i32)) -> (i32, i32) {
    let dx = aim.0 - origin.0;
    let dy = aim.1 - origin.1;
    let (x, y) = (dx.abs(), dy.abs());
    let index = 127 * x.min(y) / x.max(y);
    let (minor, major) = OCTANT[index as usize];
    let (vx, vy) = if x <= y { (minor, major) } else { (major, minor) };
    (vx * dx.signum(), vy * dy.signum())
}

/// Minor and major 12-bit direction components at slope increments of 1/127.
const OCTANT: [(i32, i32); 128] = [
    (0, 4096), (32, 4095), (64, 4095), (96, 4094), (128, 4093), (161, 4092),
    (193, 4091), (225, 4089), (257, 4087), (289, 4085), (321, 4083), (353, 4080),
    (385, 4077), (417, 4074), (448, 4071), (480, 4067), (511, 4063), (543, 4059),
    (574, 4055), (606, 4050), (637, 4046), (668, 4041), (699, 4035), (729, 4030),
    (760, 4024), (791, 4018), (821, 4012), (851, 4006), (881, 3999), (911, 3993),
    (941, 3986), (971, 3979), (1000, 3971), (1030, 3964), (1059, 3956), (1088, 3948),
    (1117, 3940), (1145, 3932), (1174, 3924), (1202, 3915), (1230, 3906), (1258, 3897),
    (1286, 3888), (1313, 3879), (1340, 3870), (1368, 3860), (1394, 3851), (1421, 3841),
    (1448, 3831), (1474, 3821), (1500, 3811), (1526, 3800), (1552, 3790), (1577, 3780),
    (1602, 3769), (1627, 3758), (1652, 3747), (1677, 3736), (1701, 3725), (1725, 3714),
    (1749, 3703), (1773, 3692), (1796, 3680), (1820, 3669), (1843, 3657), (1866, 3646),
    (1888, 3634), (1911, 3622), (1933, 3610), (1955, 3599), (1977, 3587), (1998, 3575),
    (2020, 3563), (2041, 3551), (2062, 3539), (2082, 3526), (2103, 3514), (2123, 3502),
    (2143, 3490), (2163, 3478), (2183, 3465), (2202, 3453), (2221, 3441), (2240, 3428),
    (2259, 3416), (2278, 3403), (2296, 3391), (2314, 3379), (2332, 3366), (2350, 3354),
    (2368, 3341), (2385, 3329), (2402, 3317), (2419, 3304), (2436, 3292), (2453, 3279),
    (2469, 3267), (2486, 3255), (2502, 3242), (2518, 3230), (2533, 3218), (2549, 3205),
    (2564, 3193), (2580, 3181), (2595, 3169), (2609, 3156), (2624, 3144), (2639, 3132),
    (2653, 3120), (2667, 3108), (2681, 3096), (2695, 3084), (2709, 3072), (2722, 3060),
    (2736, 3048), (2749, 3036), (2762, 3024), (2775, 3012), (2788, 3000), (2800, 2988),
    (2813, 2977), (2825, 2965), (2837, 2953), (2849, 2942), (2861, 2930), (2873, 2919),
    (2884, 2907), (2896, 2896),
];

#[cfg(test)]
fn missile_velocity(row: &MissileRow, level: i32, override_velocity: Option<i32>, states: &UnitStates) -> (i32, i32) {
    slowed_missile_velocity(row, level, override_velocity, states, Some(STATE_SLOW_MISSILES))
}
/// Callers supply overrides in fixed point, including the shift for flag 4 without 0x10.
/// Slow Missiles scales only the launch speed. Each percentage truncates separately.
fn slowed_missile_velocity(row: &MissileRow, level: i32, override_velocity: Option<i32>, states: &UnitStates, slow_state: Option<u32>) -> (i32, i32) {
    let mut velocity = override_velocity.unwrap_or_else(|| ((row.vel_lev * level) / 8 + row.vel) << 8);
    if row.flags & 0x08 != 0
        && let Some(state) = slow_state.filter(|&state| states.get(state))
        && let Some(index) = states.by_state(state)
    {
        let percent = states.lists[index].base(cstat::SKILL_HANDOFATHENA);
        velocity = velocity.wrapping_mul(percent) / 100;
    }
    (velocity.wrapping_mul(75) / 100, row.max_vel << 8)
}

// ---- the missile damage chain ----

/// Damage before applying the missile's stat list.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct MissileDamage {
    /// 1 weapon damage, 2 bonus (critical/deadly), 0x100/0x200/0x400 bypass.
    pub(crate) flags: u32,
    pub(crate) min: i32,
    pub(crate) max: i32,
    pub(crate) fire_min: i32,
    pub(crate) fire_max: i32,
    pub(crate) fire_len: i32,
    pub(crate) light_min: i32,
    pub(crate) light_max: i32,
    pub(crate) magic_min: i32,
    pub(crate) magic_max: i32,
    pub(crate) cold_min: i32,
    pub(crate) cold_max: i32,
    pub(crate) cold_len: i32,
    pub(crate) pois_min: i32,
    pub(crate) pois_max: i32,
    pub(crate) pois_len: i32,
    pub(crate) pois_count: i32,
    pub(crate) life_min: i32,
    pub(crate) life_max: i32,
    pub(crate) mana_min: i32,
    pub(crate) mana_max: i32,
    pub(crate) stam_min: i32,
    pub(crate) stam_max: i32,
    pub(crate) stun_len: i32,
    pub(crate) burn_min: i32,
    pub(crate) burn_max: i32,
    pub(crate) burn_len: i32,
    pub(crate) demon_pct: i32,
    pub(crate) undead_pct: i32,
    pub(crate) target_ac: i32,
    pub(crate) dmg_pct: i32,
}

/// Owner stats and three bonus rolls used to compute missile damage.
pub(crate) struct Owner<'a> {
    pub(crate) stat: &'a dyn Fn(u32) -> i32,
    pub(crate) class: i32,
    pub(crate) weapon: Option<&'a WeaponProfile>,
    pub(crate) other: Option<&'a WeaponProfile>,
    /// Weapon bonuses of types 1 and 2.
    pub(crate) bonus: [i32; 3],
    /// The skill path's values (the missile's `Skill` column or flag 0x8000), computed by the
    /// caller from the skill row.
    pub(crate) skill: Option<SkillDamage>,
    /// The owner is a hireling: without a weapon its dexterity seeds the damage percent.
    pub(crate) merc: bool,
}

/// Skill damage includes physical and elemental bounds, element and duration. Missile SrcDamage
/// 0xFF forces the source contribution to zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SkillDamage {
    pub(crate) src: i32,
    pub(crate) min: i32,
    pub(crate) max: i32,
    pub(crate) etype: i32,
    pub(crate) emin: i32,
    pub(crate) emax: i32,
    pub(crate) elen: i32,
}

impl MissileRow {
    /// The skill whose damage the missile carries: `Skill`, or with flag 0x8000 the missile's
    /// own skill when positive; `None` for the plain path.
    pub(crate) fn damage_skill(&self, missile_skill: i32) -> Option<i32> {
        if self.skill <= 0 && self.flags & 0x8000 == 0 {
            return None;
        }
        if self.flags & 0x8000 != 0 && missile_skill > 0 {
            return Some(missile_skill);
        }
        Some(self.skill)
    }
}

/// Apply elemental mastery as a percentage of each bound.
fn mastery_stat(etype: i32, native: bool) -> Option<u32> {
    match etype {
        1 => Some(cstat::PASSIVE_FIRE_MASTERY),
        2 => Some(cstat::PASSIVE_LTNG_MASTERY),
        3 if native => Some(cstat::PASSIVE_MAG_MASTERY),
        4 | 12 => Some(cstat::PASSIVE_COLD_MASTERY),
        5 => Some(cstat::PASSIVE_POIS_MASTERY),
        _ => None,
    }
}

/// Source of the parent missile damage contribution.
pub(crate) struct SourceUnit<'a> {
    pub(crate) stat: &'a dyn Fn(u32) -> i32,
    pub(crate) seed: &'a mut Seed,
}

/// Calculate missile damage with optional skill synergy formulas and inherited source missile
/// damage.
pub(crate) fn evaluate_missile_formula_with<'d>(
    row: &MissileRow,
    level: i32,
    owner: &Owner<'_>,
    seed: &mut Seed,
    miss_code: Option<&[u8]>,
    mut skill_eval: Option<&mut (dyn FnMut(i32, u8) -> i32 + 'd)>,
    mut source_unit: Option<SourceUnit<'_>>,
) -> MissileDamage {
    let stat = owner.stat;
    let mut d = MissileDamage::default();
    let (source, src_miss_dmg, calc_min, calc_max, etype, emin, emax, elen);
    if let Some(skill) = owner.skill {
        source = if row.src_damage == 0xFF { 0 } else { skill.src };
        src_miss_dmg = 0;
        (calc_min, calc_max, etype, emin, emax, elen) = (skill.min, skill.max, skill.etype, skill.emin, skill.emax, skill.elen);
    } else {
        let code = miss_code.unwrap_or(&[]);
        (source, src_miss_dmg, etype) = (row.src_damage, row.src_miss_dmg, row.etype);
        (calc_min, calc_max) = skill_cast::missile_physical_damage(code, row, level, Some(seed), skill_eval.as_deref_mut());
        let (mut lo, mut hi, len) = skill_cast::missile_elemental_damage(code, row, level, Some(seed), skill_eval);
        if row.flags & 0x100 != 0
            && let Some(id) = mastery_stat(row.etype, row.native)
        {
            let m = stat(id);
            lo = lo.wrapping_add(apply_percent(lo, m, 100));
            hi = hi.wrapping_add(apply_percent(hi, m, 100));
        }
        (emin, emax, elen) = (lo, hi, len);
    }
    for (bit, flag) in [(1, 0x100), (2, 0x200), (4, 0x400)] {
        if row.holy & bit != 0 {
            d.flags |= flag;
        }
    }
    let mut src = 0;
    let (mut item_min_pct, mut item_max_pct) = (0, 0);
    if source != 0 {
        src = source;
        d.flags |= 1;
        if has_bonus_stats(owner, seed) {
            d.flags |= 2;
        }
        let (min_stat, max_stat);
        let mut bonus = 0;
        if let Some(weapon) = owner.weapon {
            if row.flags & 0x4000 != 0 && weapon.two_handed {
                src /= 2;
            }
            bonus = owner.bonus[1]
                + stat(stat::STRENGTH) * weapon.str_bonus / 100
                + stat(stat::DEXTERITY) * weapon.dex_bonus / 100;
            (min_stat, max_stat) = if weapon.throwable {
                (cstat::ITEM_THROW_MINDAMAGE, cstat::ITEM_THROW_MAXDAMAGE)
            } else if weapon_handedness(owner.class, owner.weapon, owner.other) != 2 {
                (cstat::MINDAMAGE, cstat::MAXDAMAGE)
            } else {
                (cstat::SECONDARY_MINDAMAGE, cstat::SECONDARY_MAXDAMAGE)
            };
            if weapon.is_a(ITYPE_BLUNT) {
                d.undead_pct += 50;
            }
        } else {
            if owner.merc {
                d.dmg_pct = stat(stat::DEXTERITY);
            }
            (min_stat, max_stat) = (cstat::MINDAMAGE, cstat::MAXDAMAGE);
        }
        d.min = (stat(min_stat) << 8).wrapping_mul(src) / 128;
        d.max = (stat(max_stat) << 8).wrapping_mul(src) / 128;
        d.dmg_pct += stat(cstat::DAMAGEPERCENT) + bonus;
        item_min_pct = stat(cstat::ITEM_MINDAMAGE_PERCENT);
        item_max_pct = stat(cstat::ITEM_MAXDAMAGE_PERCENT);
        d.demon_pct += stat(cstat::ITEM_DEMONDAMAGE_PERCENT);
        d.undead_pct += stat(cstat::ITEM_UNDEADDAMAGE_PERCENT);
        d.target_ac += stat(cstat::ITEM_DAMAGETARGETAC);
        for (id, flag) in [(cstat::SKILL_BYPASS_UNDEAD, 0x100), (cstat::SKILL_BYPASS_DEMONS, 0x200), (cstat::SKILL_BYPASS_BEASTS, 0x400)] {
            if stat(id) != 0 {
                d.flags |= flag;
            }
        }
    } else if src_miss_dmg != 0
        && let Some(src_unit) = source_unit.as_mut()
    {
        if has_bonus_stats_no_weapon(src_unit.stat, src_unit.seed) {
            d.flags |= 2;
        }
        let sstat = src_unit.stat;
        d.min = sstat(cstat::MINDAMAGE).wrapping_mul(src_miss_dmg) / 128;
        d.max = sstat(cstat::MAXDAMAGE).wrapping_mul(src_miss_dmg) / 128;
        d.dmg_pct = sstat(cstat::DAMAGEPERCENT);
        item_min_pct = sstat(cstat::ITEM_MINDAMAGE_PERCENT);
        item_max_pct = sstat(cstat::ITEM_MAXDAMAGE_PERCENT);
        d.demon_pct += sstat(cstat::ITEM_DEMONDAMAGE_PERCENT);
        d.undead_pct += sstat(cstat::ITEM_UNDEADDAMAGE_PERCENT);
        d.target_ac += sstat(cstat::ITEM_DAMAGETARGETAC);
    }
    d.dmg_pct = (d.dmg_pct + item_min_pct.max(item_max_pct)).max(-90);
    d.min = d.min.wrapping_add(calc_min);
    d.max = d.max.wrapping_add(calc_max);
    match etype {
        1 => (d.fire_min, d.fire_max, d.fire_len) = (emin, emax, elen),
        2 => (d.light_min, d.light_max) = (emin, emax),
        3 => (d.magic_min, d.magic_max) = (emin, emax),
        4 | 12 => (d.cold_min, d.cold_max, d.cold_len) = (emin, emax, elen),
        5 => (d.pois_min, d.pois_max, d.pois_len) = (emin, emax, elen),
        6 => (d.life_min, d.life_max) = (emin, emax),
        7 => (d.mana_min, d.mana_max) = (emin, emax),
        8 => (d.stam_min, d.stam_max) = (emin, emax),
        9 => d.stun_len = elen,
        11 => (d.burn_min, d.burn_max, d.burn_len) = (emin, emax, elen),
        _ => {}
    }
    if src != 0 {
        add_stats_to_damage(&mut d, stat, 8);
        calculate_final_damage(&mut d, src);
    } else if src_miss_dmg != 0
        && let Some(src_unit) = source_unit
    {
        add_stats_to_damage(&mut d, src_unit.stat, 0);
        calculate_final_damage(&mut d, src_miss_dmg);
    }
    d
}

/// Calculate damage without a skill using the owner's stats and seed.
pub(crate) fn evaluate_missile_formula(
    row: &MissileRow,
    level: i32,
    owner: &Owner<'_>,
    seed: &mut Seed,
    _unported: &mut Vec<&'static str>,
) -> MissileDamage {
    evaluate_missile_formula_with(row, level, owner, seed, None, None, None)
}

/// Check bonus damage inherited from a source missile.
fn has_bonus_stats_no_weapon(stat: &dyn Fn(u32) -> i32, seed: &mut Seed) -> bool {
    if ((seed.draw() % 100) as i32) < stat(cstat::PASSIVE_CRITICAL_STRIKE) {
        return true;
    }
    let deadly = stat(cstat::DEADLYSTRIKE);
    deadly != 0 && ((seed.draw() % 100) as i32) < deadly
}

/// Roll critical strike, deadly strike if present and then the weapon's type-2 bonus if nonzero.
/// Stop at the first success.
fn has_bonus_stats(owner: &Owner<'_>, seed: &mut Seed) -> bool {
    let stat = owner.stat;
    if ((seed.draw() % 100) as i32) < stat(cstat::PASSIVE_CRITICAL_STRIKE) {
        return true;
    }
    let deadly = stat(cstat::DEADLYSTRIKE);
    if deadly != 0 && ((seed.draw() % 100) as i32) < deadly {
        return true;
    }
    if owner.weapon.is_some() {
        let bonus = owner.bonus[2];
        if bonus != 0 && ((seed.draw() % 100) as i32) < bonus {
            return true;
        }
    }
    false
}

/// Add the owner's damage stats at the requested shift.
fn add_stats_to_damage(d: &mut MissileDamage, stat: &dyn Fn(u32) -> i32, shift: u32) {
    d.fire_min += stat(cstat::FIREMINDAM) << shift;
    d.fire_max += stat(cstat::FIREMAXDAM) << shift;
    d.light_min += stat(cstat::LIGHTMINDAM) << shift;
    d.light_max += stat(cstat::LIGHTMAXDAM) << shift;
    d.magic_min += stat(cstat::MAGICMINDAM) << shift;
    d.magic_max += stat(cstat::MAGICMAXDAM) << shift;
    d.cold_min += stat(cstat::COLDMINDAM) << shift;
    d.cold_max += stat(cstat::COLDMAXDAM) << shift;
    d.cold_len += stat(cstat::COLDLENGTH);
    d.pois_min += stat(cstat::POISONMINDAM);
    d.pois_max += stat(cstat::POISONMAXDAM);
    let override_len = stat(cstat::SKILL_POISON_OVERRIDE_LENGTH);
    if override_len > 0 {
        d.pois_len += override_len;
    } else {
        d.pois_len += stat(cstat::POISONLENGTH);
        d.pois_count += stat(cstat::POISON_COUNT);
    }
    d.life_min += stat(cstat::LIFEDRAINMINDAM);
    d.mana_min += stat(cstat::MANADRAINMINDAM);
    d.burn_min += stat(cstat::BURNINGMIN);
    d.burn_max += stat(cstat::BURNINGMAX);
    d.burn_len += stat(cstat::FIRELENGTH);
}

/// Below 0x80 scale elemental damage by `src / 128`.
fn calculate_final_damage(d: &mut MissileDamage, src: i32) {
    if src == 0x80 {
        return;
    }
    let scale = |v: &mut i32| *v = v.wrapping_mul(src) / 128;
    for v in [
        &mut d.fire_min, &mut d.fire_max, &mut d.fire_len, &mut d.light_min, &mut d.light_max, &mut d.magic_min,
        &mut d.magic_max, &mut d.cold_min, &mut d.cold_max, &mut d.cold_len, &mut d.pois_min, &mut d.pois_max,
        &mut d.pois_len, &mut d.pois_count, &mut d.life_min, &mut d.life_max, &mut d.mana_min, &mut d.mana_max,
        &mut d.stam_min, &mut d.stam_max, &mut d.burn_min, &mut d.burn_max, &mut d.burn_len,
    ] {
        scale(v);
    }
}

/// Store damage on the missile. Damage flags 1 and 4 map to unit flags 1 and 2.
pub(crate) fn set_damage_stats(d: &MissileDamage, level: i32) -> (BTreeMap<u32, i32>, u32) {
    let mut s = BTreeMap::new();
    for (id, value) in [
        (stat::LEVEL, level),
        (cstat::MINDAMAGE, d.min),
        (cstat::MAXDAMAGE, d.max),
        (cstat::FIREMINDAM, d.fire_min),
        (cstat::FIREMAXDAM, d.fire_max),
        (cstat::FIRELENGTH, d.fire_len),
        (cstat::LIGHTMINDAM, d.light_min),
        (cstat::LIGHTMAXDAM, d.light_max),
        (cstat::MAGICMINDAM, d.magic_min),
        (cstat::MAGICMAXDAM, d.magic_max),
        (cstat::COLDMINDAM, d.cold_min),
        (cstat::COLDMAXDAM, d.cold_max),
        (cstat::COLDLENGTH, d.cold_len),
        (cstat::POISONMINDAM, d.pois_min),
        (cstat::POISONMAXDAM, d.pois_max),
        (cstat::POISONLENGTH, d.pois_len),
        (cstat::POISON_COUNT, d.pois_count),
        (cstat::LIFEDRAINMINDAM, d.life_min),
        (cstat::LIFEDRAINMAXDAM, d.life_max),
        (cstat::MANADRAINMINDAM, d.mana_min),
        (cstat::MANADRAINMAXDAM, d.mana_max),
        (cstat::STAMDRAINMINDAM, d.stam_min),
        (cstat::STAMDRAINMAXDAM, d.stam_max),
        (cstat::STUNLENGTH, d.stun_len),
        (cstat::BURNINGMIN, d.burn_min),
        (cstat::BURNINGMAX, d.burn_max),
        // The burning length overwrites the fire length.
        (cstat::FIRELENGTH, d.burn_len),
        (cstat::ITEM_DEMONDAMAGE_PERCENT, d.demon_pct),
        (cstat::ITEM_UNDEADDAMAGE_PERCENT, d.undead_pct),
        (cstat::ITEM_DAMAGETARGETAC, d.target_ac),
        (cstat::DAMAGEPERCENT, d.dmg_pct),
    ] {
        s.insert(id, value);
    }
    for (flag, id) in [(0x100, cstat::SKILL_BYPASS_UNDEAD), (0x200, cstat::SKILL_BYPASS_DEMONS), (0x400, cstat::SKILL_BYPASS_BEASTS)] {
        if d.flags & flag != 0 {
            s.insert(id, 1);
        }
    }
    if d.flags & 2 != 0 {
        s.insert(cstat::DEADLYSTRIKE, 1);
    }
    let mut unit_flags = 0;
    if d.flags & 1 != 0 {
        unit_flags |= 1;
    }
    if d.flags & 4 != 0 {
        unit_flags |= 2;
    }
    (s, unit_flags)
}

/// Require positive bounds and swap them if reversed. Apply mastery to each bound before drawing
/// from the missile seed with the upper bound excluded.
fn roll_elemental_mastery(seed: &mut Seed, min: i32, max: i32, mastery: i32) -> i32 {
    if max <= 0 || min <= 0 {
        return 0;
    }
    let (mut min, mut max) = if min > max { (max, min) } else { (min, max) };
    if mastery != 0 {
        min = min.wrapping_add(hit::apply_percent(min, mastery, 100));
        max = max.wrapping_add(hit::apply_percent(max, mastery, 100));
    }
    seed.draw_below(max.wrapping_sub(min)) as i32 + min
}

// Party experience rounding.

/// Round the division and multiplication separately to 64 significant bits with ties to even.
/// Truncate the final share. A zero sum or overflow yields 0x80000000.
pub(crate) fn x87_share(level: i32, pool: i32, sum: i32) -> i32 {
    const INDEFINITE: i32 = i32::MIN;
    if sum == 0 {
        return INDEFINITE;
    }
    if pool == 0 || level == 0 {
        return 0;
    }
    let negative = (pool < 0) ^ (sum < 0) ^ (level < 0);
    let (a, b) = (u128::from(pool.unsigned_abs()), u128::from(sum.unsigned_abs()));
    // q = m * 2^-s with m in [2^63, 2^64), rounded to nearest even.
    let mut s = 0u32;
    while (a << s) / b < 1 << 63 {
        s += 1;
    }
    let mut m = (a << s) / b;
    let r = (a << s) % b;
    if 2 * r > b || (2 * r == b && m & 1 == 1) {
        m += 1;
        if m == 1 << 64 {
            m >>= 1;
            s -= 1;
        }
    }
    // p = level * m rounded to 64 significant bits: value = p * 2^(e - s).
    let mut p = u128::from(level.unsigned_abs()) * m;
    let mut e = 0u32;
    let bits = 128 - p.leading_zeros();
    if bits > 64 {
        let sh = bits - 64;
        let low = p & ((1u128 << sh) - 1);
        let half = 1u128 << (sh - 1);
        p >>= sh;
        e = sh;
        if low > half || (low == half && p & 1 == 1) {
            p += 1;
            if p == 1 << 64 {
                p >>= 1;
                e += 1;
            }
        }
    }
    let magnitude = if e >= s {
        let up = e - s;
        if up >= 32 { return INDEFINITE } else { p.checked_shl(up).unwrap_or(u128::MAX) }
    } else {
        let down = s - e;
        if down >= 128 { 0 } else { p >> down }
    };
    if negative {
        if magnitude > 0x8000_0000 { INDEFINITE } else { (magnitude as i64).wrapping_neg() as i32 }
    } else if magnitude > 0x7FFF_FFFF {
        INDEFINITE
    } else {
        magnitude as i32
    }
}

/// Before individual experience modifiers, distribute `base + ((n - 1) * base * 0x59) / 256` in
/// proportion to member levels using [`x87_share`].
pub(crate) fn party_shares(base: i32, levels: &[i32]) -> Vec<i32> {
    let n = levels.len() as i32;
    let sum = levels.iter().fold(0i32, |a, &l| a.wrapping_add(l));
    let adj = (n - 1).wrapping_mul(base).wrapping_mul(0x59);
    let pool = (adj / 256).wrapping_add(base);
    levels.iter().map(|&level| x87_share(level, pool, sum)).collect()
}

// ---- packets ----

/// Encode values below 256 as a zero bit and 8 bits, below 65536 as bits 1, 0 and 16 bits,
/// otherwise as bits 1, 1 and 32 bits.
fn write_value_by_size(bits: &mut BitBuffer, value: u32) {
    if value < 0x100 {
        bits.write(0, 1);
        bits.write(value, 8);
    } else if value < 0x10000 {
        bits.write(1, 1);
        bits.write(0, 1);
        bits.write(value, 16);
    } else {
        bits.write(1, 1);
        bits.write(1, 1);
        bits.write(value, 32);
    }
}

/// Item update 0x3E always sends 34 bytes. Byte 1 counts used bytes plus two. Pad the remaining bit
/// buffer with zeros.
pub(crate) fn update_item_stats(guid: u32, equipped: bool, stat: u32, value: u32, layer: u32) -> Vec<u8> {
    let mut bits = BitBuffer::new(0x20);
    write_value_by_size(&mut bits, guid);
    bits.write(u32::from(equipped), 1);
    bits.write(stat, 9);
    write_value_by_size(&mut bits, value);
    if layer < 0x100 {
        bits.write(0, 1);
        bits.write(layer, 8);
    } else {
        bits.write(1, 1);
        bits.write(layer, 16);
    }
    let used = bits.finish();
    let mut packet = vec![0u8; 0x22];
    packet[0] = 0x3E;
    packet[1] = (used.len() + 2) as u8;
    packet[2..2 + used.len()].copy_from_slice(&used);
    packet
}

/// Party update 0x75 carries GUID, party ID, level and the recipient's relation flags and party
/// status.
pub(crate) fn party_info(guid: u32, party: u16, level: u16, flags: u16, partied: u16) -> Vec<u8> {
    let mut p = vec![0x75];
    p.extend_from_slice(&guid.to_le_bytes());
    p.extend_from_slice(&party.to_le_bytes());
    p.extend_from_slice(&level.to_le_bytes());
    p.extend_from_slice(&flags.to_le_bytes());
    p.extend_from_slice(&partied.to_le_bytes());
    p
}

/// The 13-byte player mode message 0x0D: guid, the message byte, position, last hit class and
/// the life percent `(hp >> 8) * 100 / (maxhp >> 8)`.
pub(crate) fn player_mode_packet(guid: u32, byte: u8, pos: (i32, i32), hit_class: u8, hp: i32, max: i32) -> Vec<u8> {
    let max = max >> 8;
    let pct = if max == 0 { 0 } else { ((hp >> 8) * 100 / max) as u8 };
    let mut p = vec![0x0D, UNIT_PLAYER as u8];
    p.extend_from_slice(&guid.to_le_bytes());
    p.push(byte);
    p.extend_from_slice(&(pos.0 as u16).to_le_bytes());
    p.extend_from_slice(&(pos.1 as u16).to_le_bytes());
    p.push(hit_class);
    p.push(pct);
    p
}

/// Overlay update 0x11 carries unit type, GUID and overlay in eight bytes.
pub(crate) fn overlay_packet(unit_type: u8, guid: u32, overlay: u16) -> Vec<u8> {
    let mut p = vec![0x11, unit_type];
    p.extend_from_slice(&guid.to_le_bytes());
    p.extend_from_slice(&overlay.to_le_bytes());
    p
}

/// Objects live outside the combat unit list. Their class identifies them in a death event.
#[derive(Clone, Copy)]
pub(super) enum HitSource {
    Unit(UnitId),
    Object(i32),
}

/// Death event 0x5A uses type 6, color 4, killer class or -1, killer type and two zero-padded
/// 16-byte names, victim first.
pub(crate) fn death_message(killer_class: i32, killer_type: u8, victim: &[u8], killer: &[u8]) -> Vec<u8> {
    let mut p = vec![0x5A, 6, 4];
    p.extend_from_slice(&killer_class.to_le_bytes());
    p.push(killer_type);
    for name in [victim, killer] {
        let mut field = [0u8; 16];
        let n = name.len().min(15);
        field[..n].copy_from_slice(&name[..n]);
        p.extend_from_slice(&field);
    }
    p
}

/// Update stats for a positive level gain.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Vitals {
    pub(crate) hp: i32,
    pub(crate) max_hp: i32,
    pub(crate) mana: i32,
    pub(crate) max_mana: i32,
    pub(crate) stamina: i32,
    pub(crate) max_stamina: i32,
    pub(crate) statpts: i32,
    pub(crate) newskills: i32,
}

/// The max values grow by `(PerLevel * delta) << 6` (the per-level column is in quarter points,
/// the stats in 1/256); hit points refill only above zero, mana and stamina always; stat points
/// and skill points grow by the per-level awards.
pub(crate) fn level_up_vitals(before: Vitals, class: &ClassLevel, delta: i32) -> Vitals {
    if delta <= 0 {
        return before;
    }
    let grow = |per_level: u8| i32::from(per_level).wrapping_mul(delta) << 6;
    let max_hp = before.max_hp.wrapping_add(grow(class.life_per_level));
    let max_mana = before.max_mana.wrapping_add(grow(class.mana_per_level));
    let max_stamina = before.max_stamina.wrapping_add(grow(class.stamina_per_level));
    Vitals {
        hp: if before.hp > 0 { max_hp } else { before.hp },
        max_hp,
        mana: max_mana,
        max_mana,
        stamina: max_stamina,
        max_stamina,
        statpts: before.statpts + class.stat_per_level * delta,
        newskills: before.newskills + class.skills_per_level * delta,
    }
}

/// Add BlockFactor to shield block. Expansion rules scale by `(dex - 15) / (2 * max(level, 1))`.
/// Cap at 75.
pub(crate) fn block_rate(toblock: i32, block_factor: i32, dexterity: i32, level: i32, expansion: bool) -> i32 {
    let mut rate = toblock + block_factor;
    if expansion {
        rate = (dexterity - 0xF) * rate / (level.max(1) * 2);
    }
    rate.min(0x4B)
}

/// Check mode interruptions with an empty cursor. Death and idle transitions always start. Attacks,
/// casts and throws yield to hit recovery, block or a near-end transition. Skills and sequences
/// also depend on class and timing.
pub(crate) fn can_interrupt(new: u32, current: u32, class: i32, near_end: bool, seqinput: bool) -> bool {
    if matches!(new, pmode::DEATH | pmode::NEUTRAL | pmode::TOWN_NEUTRAL | pmode::DEAD) {
        return true;
    }
    match current {
        pmode::DEATH | pmode::GETHIT | pmode::BLOCK | pmode::DEAD => false,
        pmode::ATTACK1 | pmode::ATTACK2 | pmode::CAST | pmode::THROW => {
            near_end || matches!(new, pmode::GETHIT | pmode::BLOCK)
        }
        pmode::KICK => near_end,
        pmode::SKILL1 => class != 0,
        15 => class != 5,
        pmode::SEQUENCE => seqinput || near_end,
        _ => true,
    }
}

// ---- area hooks ----

/// Read client vitals, parties and player lists after egress timers. Insert new party members at
/// the head.
pub(super) fn sync_in(st: &mut State, game: &Game) {
    // The gold written back by the last sync_out is the client's now.
    st.combat.gold_changed.clear();
    st.combat.new_corpses.clear();
    st.combat.knockback_ended.clear();
    st.combat.sorc.teleported.clear();
    st.combat.sorc.cast_sp1.clear();
    st.combat.barb.moved.clear();
    let mut players = Vec::with_capacity(game.clients.len());
    for unit in &mut st.units {
        let Some(index) = unit.client else { continue };
        // Death clears nonpersistent passives. Resurrection explicitly restores them.
        if unit.kind == UNIT_PLAYER && !matches!(unit.mode, pmode::DEATH | pmode::DEAD) {
            players.push(unit.id);
        }
        let client = &game.clients[index];
        if let Some(vitals) = client.unit {
            unit.set(cstat::MANA, vitals.mana);
            unit.set(cstat::MAXMANA, vitals.max_mana.wrapping_sub(unit.synced_max_bonus[1]));
            unit.set(cstat::STAMINA, vitals.stamina);
            unit.set(cstat::MAXSTAMINA, vitals.max_stamina.wrapping_sub(unit.synced_max_bonus[2]));
            st.combat.gold.insert(unit.id, vitals.gold as i32);
        }
        let old = st.combat.parties.insert(unit.id, client.party_id);
        if old != Some(client.party_id) {
            if let Some(old) = old
                && let Some(list) = st.combat.party_lists.get_mut(&old)
            {
                list.retain(|&m| m != unit.id);
            }
            if client.party_id != NO_PARTY {
                st.combat.party_lists.entry(client.party_id).or_default().insert(0, unit.id);
            }
        }
        st.combat.player_lists.insert(
            unit.id,
            client
                .player_list
                .iter()
                .map(|e| ListEntry { guid: e.guid, is_partied: e.is_partied, relationship_flags: e.relationship_flags })
                .collect(),
        );
        st.combat.names.insert(unit.id, client.char_name.clone());
        if client.hardcore {
            st.combat.hardcore.insert(unit.id);
        } else {
            st.combat.hardcore.remove(&unit.id);
        }
    }
    // Preserve the host's reverse join order even when two players join in one command. Iterating
    // units alone can reverse their order.
    if let Some(order) = &st.combat.party_order {
        let players: BTreeMap<u32, UnitId> = st.units.iter().filter(|u| u.client.is_some()).map(|u| (u.guid, u.id)).collect();
        st.combat.party_lists = order
            .iter()
            .map(|(party, members)| (*party, members.iter().filter_map(|guid| players.get(guid).copied()).collect::<Vec<_>>()))
            .filter(|(_, members)| !members.is_empty())
            .collect();
    }
    // Equipment can supply a player's only passive, even before the first skill point.
    for player in players {
        let _ = skill_cast::apply_passive_skills(st, player);
        st.reconcile_state_vitals(player);
    }
}

/// A point cast replaces SP1 without calculating a new saved destination. Publish it
/// once, whether the command or the frame writes the player back first.
pub(super) fn write_cast_sp1(sorc: &mut skill_sor::SorcState, unit: &mut Unit, vitals: &mut crate::egress::vitals::PlayerVitals) {
    if sorc.cast_sp1.remove(&unit.id)
        && let Some(&(x, y)) = sorc.cursor.get(&unit.id)
    {
        unit.path.walk_target = [x as u16, y as u16];
        vitals.path_sp1 = Some((u32::from(x as u16), u32::from(y as u16)));
    }
}

/// Publish the effective maxima together with the bonuses to subtract on the next import.
pub(crate) fn sync_resource_vitals(unit: &mut Unit, vitals: &mut crate::egress::vitals::PlayerVitals) {
    let base = |id: u32| unit.base_stats().get(&id).copied().unwrap_or(0);
    let max_life = unit.stat(stat::MAXHP);
    let max_mana = unit.stat(cstat::MAXMANA);
    let max_stamina = unit.stat(cstat::MAXSTAMINA);
    unit.synced_max_bonus = [
        max_life.wrapping_sub(base(stat::MAXHP)),
        max_mana.wrapping_sub(base(cstat::MAXMANA)),
        max_stamina.wrapping_sub(base(cstat::MAXSTAMINA)),
    ];
    vitals.max_life = max_life;
    vitals.mana = unit.stat(cstat::MANA);
    vitals.max_mana = max_mana;
    vitals.stamina = unit.stat(cstat::STAMINA);
    vitals.max_stamina = max_stamina;
}

/// Write the player units' vitals back to the clients.
pub(super) fn sync_out(st: &mut State, game: &mut Game) {
    if st.combat.rules.is_none() {
        return;
    }
    for unit in &mut st.units {
        let Some(index) = unit.client else { continue };
        let client = &mut game.clients[index];
        if unit.upgrade_life {
            client.upgrade_life_and_hit_class = true;
        }
        if let Some(vitals) = client.unit.as_mut() {
            sync_resource_vitals(unit, vitals);
            unit.sync_mana_recovery(vitals);
            vitals.dead = matches!(unit.mode, pmode::DEATH | pmode::DEAD);
            let teleported = st.combat.sorc.teleported.contains(&unit.id);
            if teleported {
                // Keep the landing visible to the world path after this one-shot writeback.
                st.teleported.insert(unit.id);
                client.unit_room = unit.room;
                client.teleported = Some(crate::world::portal::reassign(unit.guid, [unit.pos.0 as u16, unit.pos.1 as u16]));
            }
            if teleported
                || unit.path.dynamic.is_some() && st.combat.knockback.contains(&unit.id)
                || st.combat.knockback_ended.contains(&unit.id)
                || st.combat.barb.moving.contains(&unit.id)
                || st.combat.barb.moved.contains(&unit.id)
            {
                // Combat movement owns the player's position until the next import.
                vitals.position = (unit.pos.0 as u32, unit.pos.1 as u32);
            }
            // Velocity bytes in 0x95/0x96 use the cast point until a knockback, charge or leap
            // changes the path target. Teleport preserves it.
            write_cast_sp1(&mut st.combat.sorc, unit, vitals);
            if let Some(path) = unit.path.dynamic.as_deref()
                && (st.combat.knockback.contains(&unit.id)
                    || st.combat.barb.moving.contains(&unit.id)
                    || st.combat.barb.moved.contains(&unit.id))
            {
                vitals.path_sp1 = Some((u32::from(path.target[0]), u32::from(path.target[1])));
            }
            if st.combat.gold_changed.contains(&unit.id) {
                let gold = st.combat.gold.get(&unit.id).copied().unwrap_or(0);
                // Gold changes travel with vitals, outside the changed stat list.
                vitals.gold = gold as u32;
                if let Some(loot) = st.loot.as_mut() {
                    loot.set_synced_gold(index, gold);
                }
            }
        }
        for &(owner, corpse) in &st.combat.new_corpses {
            if owner == unit.id && !client.corpses.contains(&corpse) {
                client.corpses.push(corpse);
            }
        }
    }
    // Consume the one-shot sync flags so a second `sync_players_out` in the same frame is
    // idempotent (the area's gold does not overwrite a later inventory change).
    st.combat.gold_changed.clear();
    st.combat.new_corpses.clear();
    st.combat.knockback_ended.clear();
    st.combat.sorc.teleported.clear();
    st.combat.sorc.cast_sp1.clear();
    st.combat.barb.moved.clear();
}

/// Select a left or right skill for the client's player (0x3C).
pub(super) fn select_skill(st: &mut State, client: usize, skill: i32, left: bool) {
    let Some(unit) = st.units.iter().find(|u| u.client == Some(client)) else { return };
    let id = unit.id;
    if left {
        st.combat.left_skill.insert(id, skill);
    } else {
        st.combat.right_skill.insert(id, skill);
    }
}

/// Queue direct sends before room updates.
pub(super) fn flush_direct(st: &mut State, game: &mut Game) {
    for (client, packet) in std::mem::take(&mut st.combat.direct) {
        if let Some(c) = game.clients.get_mut(client) {
            c.queue_packet(&packet);
        }
    }
    for (client, stats) in std::mem::take(&mut st.combat.changed) {
        if let Some(c) = game.clients.get_mut(client) {
            c.changed_stats.extend(stats);
        }
    }
    if st.rules.native_d2r {
        st.combat.warlock.flush_successes(game);
    }
}

// Inventory callbacks can only see the inventory, combat sees both, and world
// events see all three. Each writer supersedes every earlier sound it can see.
// Resolve the remaining writes before any viewer filters on the listener.
fn inventory_sound_pending(st: &State, client: usize) -> bool {
    st.loot.as_ref().is_some_and(|loot| loot.inventories.iter()
        .any(|inv| inv.client == client && inv.sound.is_some()))
}

fn clear_inventory_sound(st: &mut State, client: usize) {
    if let Some(loot) = &mut st.loot
        && let Some(inv) = loot.inventories.iter_mut().find(|inv| inv.client == client)
    {
        inv.sound = None;
        inv.sound_to_room = false;
    }
}

/// Send this sound only to the owner during the player's room update.
pub(super) fn attach_player_sound(st: &mut State, unit: UnitId, sound: u16) {
    if !st.rules.native_d2r && let Some(client) = st.units[unit as usize].client {
        clear_inventory_sound(st, client);
    }
    st.combat.visits.entry(unit).or_default().sound = Some(sound);
}

impl super::Area {
    pub(crate) fn player_sound_pending(&self, game: &Game, client: usize) -> bool {
        if game.clients[client].event_sound.is_some() {
            return true;
        }
        !self.st.rules.native_d2r && (inventory_sound_pending(&self.st, client)
            || self.st.combat.visits.iter().any(|(&id, visit)| {
                visit.sound.is_some() && self.st.units[id as usize].client == Some(client)
            }))
    }

    /// Replace the previous sound and listener, keeping the player's first room link.
    pub(crate) fn attach_player_event_sound(&mut self, game: &mut Game, client: usize, sound: u16, only_self: bool) {
        if !self.st.rules.native_d2r {
            clear_inventory_sound(&mut self.st, client);
            if let Some(player) = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))
                && let Some(visit) = self.st.combat.visits.get_mut(&player.id)
            {
                visit.sound = None;
            }
        }
        let packet = crate::world::portal::player_sound(game.clients[client].guid, sound);
        game.clients[client].event_sound = Some((packet, only_self.then_some(client)));
        crate::egress::frame::link_unit(game, client);
    }
}

/// A still pending inventory sound followed the last combat or world sound.
/// Likewise a remaining combat sound followed the last world sound.
pub(super) fn resolve_player_sound(st: &mut State, game: &mut Game, unit: UnitId, client: usize) {
    if st.rules.native_d2r {
        return;
    }
    let inventory = inventory_sound_pending(st, client);
    let visit = st.combat.visits.get_mut(&unit);
    if inventory {
        if let Some(visit) = visit {
            visit.sound = None;
        }
    } else if !visit.is_some_and(|visit| visit.sound.is_some()) {
        return;
    }
    if let Some(owner) = game.clients.get_mut(client) {
        owner.event_sound = None;
    }
}

/// Whether a flag, queued message, state change or overlay requires a player update this frame.
pub(super) fn player_linked(st: &State, unit: &Unit) -> bool {
    unit.do_update
        || st.teleported.contains(&unit.id)
        || unit.upgrade_life
        || !unit.queue.is_empty()
        || unit.states.has_changes()
        || st.combat.overlays.contains_key(&unit.id)
        || st.combat.visits.get(&unit.id).is_some_and(|visit| visit.refresh || visit.sound.is_some() || visit.level.is_some())
        || item_bridge::items_refresh(st, unit)
}

fn player_visible_rooms(game: &Game, recipient: usize) -> Vec<u32> {
    let client = &game.clients[recipient];
    let mut rooms = client.adjacent_rooms.clone();
    if let Some(room) = client.room && !rooms.contains(&room) {
        rooms.push(room);
    }
    rooms
}

/// A reveal needs the current mode even after the frame that started it. During first
/// placement the client already sees the rooms revealed so far but has no assigned room.
pub(crate) fn player_init_messages(st: &State, game: &Game, recipient: usize, unit: &Unit, world_mode: Option<&[u8]>) -> Vec<Vec<u8>> {
    let rooms = player_visible_rooms(game, recipient);
    // Both world hosts supply movement packets. Combat modes always use the live unit.
    let mut packets = if matches!(unit.mode, pmode::NEUTRAL | pmode::TOWN_NEUTRAL | pmode::WALK | pmode::TOWN_WALK | pmode::RUN)
        && let Some(packet) = world_mode
    {
        vec![packet.to_vec()]
    } else {
        mode_message(st, game, unit, recipient, &rooms)
    };
    packets.extend(player_queue(st, game, recipient, unit));
    packets
}

/// Send equipment and mode updates before queued messages. Send 0xAB only to a potential attacker
/// without a pending life update. Owner sound precedes life, state, overlay and level updates.
pub(super) fn player_parts(st: &State, game: &Game, recipient: usize, unit: &Unit) -> PlayerParts {
    let mut parts = PlayerParts::default();
    if game.clients[recipient].room.is_none() {
        return parts;
    }
    let rooms = player_visible_rooms(game, recipient);
    // Merge potion changes before walking the graphics bits in ascending state order.
    let potions = unit.client.and_then(|client| game.clients[client].unit.as_ref()).filter(|v| v.state_gfx != 0);
    if unit.states.has_changes() || potions.is_some() {
        let states = unit.states.for_player_update(&st.rules.states, unit.guid, potions);
        parts.states = crate::monster::states::delta_packets(UNIT_PLAYER as u8, unit.guid, &states, &st.rules.states);
    }
    // Send the pending overlay.
    if let Some(&overlay) = st.combat.overlays.get(&unit.id) {
        parts.overlay.push(overlay_packet(UNIT_PLAYER as u8, unit.guid, overlay));
    }
    let owner = unit.client == Some(recipient);
    let visit = st.combat.visits.get(&unit.id).copied().unwrap_or_default();
    if owner && let Some(sound) = visit.sound {
        parts.sound.push(crate::world::portal::player_sound(unit.guid, sound));
    }
    // Send item updates to another player's client.
    if !owner {
        parts.items = item_bridge::observer_item_packets(st, unit, st.combat.rules.is_some() && visit.refresh);
        if let (Some(loot), Some(client)) = (&st.loot, unit.client)
            && let Some(sound) = loot.inventories.iter().find(|inv| inv.client == client).and_then(|inv| inv.observer_sound())
        {
            parts.sound.push(crate::world::portal::player_sound(unit.guid, sound));
        }
    }
    if st.combat.rules.is_none() {
        return parts;
    }
    if visit.refresh {
        for opcode in [0x47u8, 0x48] {
            let mut p = vec![opcode, UNIT_PLAYER as u8, 0];
            p.extend_from_slice(&unit.guid.to_le_bytes());
            p.extend_from_slice(&[0, 0, 0, 0]);
            parts.items.push(p);
        }
    }
    if unit.do_update {
        parts.mode = mode_message(st, game, unit, recipient, &rooms);
    }
    parts.queue = player_queue(st, game, recipient, unit);
    if unit.upgrade_life {
        let (hp, max) = (unit.stat(stat::HITPOINTS), unit.stat(stat::MAXHP));
        parts.life = Some(player_mode_packet(unit.guid, 0x13, unit.pos, unit.last_hit_class, hp, max));
    }
    parts.attributes = unchanged_stat_updates(st, unit, owner, visit.level);
    parts
}

/// Read the queue for one observer. Other observers and the regular frame update still need it.
fn player_queue(st: &State, game: &Game, recipient: usize, unit: &Unit) -> Vec<Vec<u8>> {
    if unit.queue.is_empty() {
        return Vec::new();
    }
    let control = st.units.iter().find(|u| u.client == Some(recipient));
    let rooms = control.and_then(|c| st.cast_rooms(c, &game.clients[recipient]));
    let find = |kind, guid| st.queued_cast_target(game, unit.room, kind, guid);
    // Between players, test the recipient's hostility toward the other player.
    let attackable = match (control, unit.client) {
        (Some(_), Some(owner_client)) => crate::egress::frame::can_attack(game, recipient, owner_client),
        _ => false,
    };
    let view = crate::monster::unit_queue::DrainView {
        unit_type: unit.kind as u8,
        guid: unit.guid,
        upgrade_life: unit.upgrade_life,
        attackable,
        find: &find,
        rooms: rooms.as_deref(),
    };
    crate::monster::unit_queue::drain(&unit.queue, &view)
}

/// Stats checked in order at the end of each recipient's player update.
const DISPATCHED_STATS: [u32; 5] = [stat::VELOCITYPERCENT, stat::ATTACKRATE, stat::LEVEL, stat::STRENGTH, stat::DEXTERITY];

/// Send changed base values for [`DISPATCHED_STATS`] as 0x1D, 0x1E or 0x1F to the owner and 0x20 to
/// others. A level gain counts before the owner's list is flushed.
fn unchanged_stat_updates(st: &State, unit: &Unit, owner: bool, level: Option<i32>) -> Vec<Vec<u8>> {
    let changed = unit.client.and_then(|client| st.combat.frame_changed.get(&client));
    let mut packets = Vec::new();
    for id in DISPATCHED_STATS {
        let value = match level {
            Some(level) if id == stat::LEVEL => level,
            _ if changed.is_some_and(|list| list.contains(&(id as u16))) => unit.base_stats().get(&id).copied().unwrap_or(0),
            _ => continue,
        };
        if owner {
            if let Ok(packet) = crate::egress::writers::set_attribute(id as u16, value as u32) {
                packets.push(packet);
            }
        } else {
            let mut p = vec![0x20];
            p.extend_from_slice(&unit.guid.to_le_bytes());
            p.push(id as u8);
            p.extend_from_slice(&(value as u32).to_le_bytes());
            packets.push(p);
        }
    }
    packets
}

/// Static targets keep their GUID outside the actor table. Resolve the room at
/// delivery so a picked-up item falls back to the caster's retained SP1.
fn static_cast_target(st: &State, unit: &Unit, skill: i32) -> Option<(u8, u32, Option<u32>)> {
    if !st.combat.rules.as_ref()?.skills.get(skill as usize)?.target_item() {
        return None;
    }
    let summon = &st.combat.summon;
    if let Some(&guid) = summon.item_target.get(&unit.id) {
        let loot = st.loot.as_ref()?;
        let item = &loot.items[loot.find(guid)?];
        return Some((crate::item::pickup::UNIT_ITEM, guid, item.room));
    }
    let &guid = summon.object_target.get(&unit.id)?;
    let (x, y) = summon.skill_objects.get(&guid)?.pos;
    let room = if !st.map_rooms && st.map.rooms.len() == 1 {
        unit.room
    } else {
        st.map.room_at_near(unit.room.map(|r| r as usize), x, y).map(|r| r as u32)
    };
    Some((skill_sor::UNIT_OBJECT, guid, room))
}

/// Death, idle, recovery, block and dead modes use 0x0D. Casts use 0x4C for a nearby unit or 0x4D
/// for a point. Only skill flag 4 echoes a cast to its owner. Knockback sends 0x0F to everyone.
/// Other movement sends 0x10 for nearby targets or 0x0F with SP1 to observers.
fn mode_message(st: &State, game: &Game, unit: &Unit, recipient: usize, rooms: &[u32]) -> Vec<Vec<u8>> {
    let owner = unit.client == Some(recipient);
    let (hp, max) = (unit.stat(stat::HITPOINTS), unit.stat(stat::MAXHP));
    let byte = match unit.mode {
        pmode::DEATH => 8,
        pmode::NEUTRAL | pmode::TOWN_NEUTRAL if !owner => 7,
        pmode::NEUTRAL | pmode::TOWN_NEUTRAL => return Vec::new(),
        pmode::GETHIT => 6,
        pmode::BLOCK => 0x12,
        pmode::DEAD => 9,
        pmode::WALK | pmode::TOWN_WALK | pmode::RUN if !owner => {
            let Some(client) = unit.client else { return Vec::new() };
            let Some((target, sp1)) = crate::item::walk::move_target(st, client) else { return Vec::new() };
            let run = unit.mode == pmode::RUN;
            let (x, y) = (unit.pos.0 as u16, unit.pos.1 as u16);
            let mut p;
            match target {
                Some((kind, guid, room)) if room.is_some_and(|r| rooms.contains(&r)) => {
                    p = vec![0x10, UNIT_PLAYER as u8];
                    p.extend_from_slice(&unit.guid.to_le_bytes());
                    p.push(if run { 0x18 } else { 0 });
                    p.push(kind);
                    p.extend_from_slice(&guid.to_le_bytes());
                }
                _ => {
                    p = vec![0x0F, UNIT_PLAYER as u8];
                    p.extend_from_slice(&unit.guid.to_le_bytes());
                    p.push(if run { 0x17 } else { 1 });
                    p.extend_from_slice(&sp1[0].to_le_bytes());
                    p.extend_from_slice(&sp1[1].to_le_bytes());
                    p.push(0);
                }
            }
            p.extend_from_slice(&x.to_le_bytes());
            p.extend_from_slice(&y.to_le_bytes());
            return vec![p];
        }
        pmode::KNOCKBACK => {
            let target = unit.path.dynamic.as_ref().map_or(unit.pos, |p| {
                let [x, y] = p.target;
                (i32::from(x), i32::from(y))
            });
            let mut p = vec![0x0F, UNIT_PLAYER as u8];
            p.extend_from_slice(&unit.guid.to_le_bytes());
            p.push(0x14);
            p.extend_from_slice(&(target.0 as u16).to_le_bytes());
            p.extend_from_slice(&(target.1 as u16).to_le_bytes());
            p.push(unit.last_hit_class as u8);
            p.extend_from_slice(&(unit.pos.0 as u16).to_le_bytes());
            p.extend_from_slice(&(unit.pos.1 as u16).to_le_bytes());
            return vec![p];
        }
        7 | 8 | 10..=16 | pmode::SEQUENCE => {
            let Some(skill_id) = st.combat.current_skill.get(&unit.id).copied() else { return Vec::new() };
            if owner && !st.combat.cast_to_owner.contains(&unit.id) {
                return Vec::new();
            }
            let level = skill_level(st, unit, skill_id) as u8;
            // A revealed actor can already be outside the control unit's neighborhood.
            // Only then does the mode use the target's SP1 instead of the caster's.
            let actor = unit.target.and_then(|id| registered_actor(st, id))
                .filter(|t| t.room.is_some_and(|room| rooms.contains(&room)));
            let target = if unit.target.is_some() {
                actor.and_then(|t| {
                    let control = st.units.iter().find(|u| u.client == Some(recipient))?;
                    let near = st.cast_rooms(control, &game.clients[recipient])?;
                    near.contains(&t.room?).then_some((t.kind as u8, t.guid))
                })
            } else {
                static_cast_target(st, unit, skill_id).and_then(|(kind, guid, room)| {
                    rooms.contains(&room?).then_some((kind, guid))
                })
            };
            let cast = match target {
                Some((target_type, target_id)) => CastPacket::OnUnit {
                    queued: false,
                    unit_type: UNIT_PLAYER as u8,
                    unit_id: unit.guid,
                    skill: skill_id as u16,
                    level,
                    target_type,
                    target_id,
                    item_effect: 0,
                },
                _ => {
                    // Object skills also set the effect cursor. Only a pending point
                    // command replaces SP1, even after the skill consumes its target.
                    let sorc = &st.combat.sorc;
                    let (x, y) = if let Some(target) = actor {
                        target.cast_sp1(game)
                    } else if sorc.cast_sp1.contains(&unit.id)
                        && let Some(&(x, y)) = sorc.cursor.get(&unit.id)
                    {
                        (x as u16, y as u16)
                    } else {
                        unit.cast_sp1(game)
                    };
                    CastPacket::AtPoint {
                        queued: false,
                        unit_type: UNIT_PLAYER as u8,
                        unit_id: unit.guid,
                        skill: skill_id as u32,
                        level,
                        x,
                        y,
                        item_effect: 0,
                    }
                }
            };
            return vec![cast.encode()];
        }
        _ => return Vec::new(),
    };
    // Idle updates to other clients carry hit class zero.
    let hit_class = if byte == 7 { 0 } else { unit.last_hit_class };
    let stop = player_mode_packet(unit.guid, byte, unit.pos, hit_class, hp, max);
    if owner && unit.mode == pmode::DEATH {
        // The death stop always reports the current loss, even when it is zero.
        let loss = crate::egress::writers::set_attribute(cstat::GOLDLOST as u16, unit.stat(cstat::GOLDLOST) as u32)
            .expect("gold lost fits the attribute ID");
        return vec![stop, loss];
    }
    vec![stop]
}

/// Missing skills return zero. Default skills 0 through 5 start at level one.
pub(crate) fn skill_level(st: &State, unit: &Unit, skill_id: i32) -> i32 {
    // Charged skills use the item's level without player skill bonuses.
    if let Some(owner) = item_charges::current_item_owner(st, unit.id, skill_id) {
        return item_charges::charged_level(st, unit.id, skill_id, owner).unwrap_or(0);
    }
    own_skill_level(st, unit, skill_id).unwrap_or(0)
}

/// A grant establishes ownership only. Its value enters the bonus calculation once.
fn own_skill_base(st: &State, unit: &Unit, skill_id: i32) -> Option<i32> {
    let learned = st.combat.skill_levels.get(&unit.id).and_then(|m| m.get(&skill_id)).copied();
    learned.or((0..=5).contains(&skill_id).then_some(1)).or_else(|| {
        crate::item::skill_select::granted_skills(st, unit.id).any(|skill| skill == skill_id).then_some(0)
    })
}

fn own_skill_level(st: &State, unit: &Unit, skill_id: i32) -> Option<i32> {
    let base = own_skill_base(st, unit, skill_id)?;
    let row = st.combat.rules.as_ref().and_then(|r| r.skills.get(skill_id as usize));
    let bonus = row.map_or(0, |row| skill_level_bonus(unit, skill_id, base, row));
    Some(base.wrapping_add(bonus).clamp(0, st.rules.experience.max_level(0).max(0)))
}

/// Reveal only skills the monster actually owns. Summons can inherit skills without
/// a MonStats level or an entry in the AI's casting order.
pub(super) fn monster_skill_levels(st: &State, unit: &Unit, skill: i16) -> Option<(u8, u8)> {
    let row = st.combat.rules.as_ref()?.skills.get(usize::try_from(skill).ok()?)?;
    let skill = i32::from(skill);
    let base = *st.combat.skill_levels.get(&unit.id)?.get(&skill)?;
    let bonus = skill_level_bonus(unit, skill, base, row);
    let level = base.clamp(0, st.rules.experience.max_level(0).max(0));
    Some((level as u8, bonus as u8))
}

/// Players cap nonclass bonuses on their own class's skills. Other units cap them
/// only when they already have a positive base level.
fn skill_level_bonus(unit: &Unit, skill_id: i32, base: i32, row: &SkillRow) -> i32 {
    let shrine = if unit.state(crate::item::skill_select::STATE_SHRINE_SKILL) { 2 } else { 0 };
    let mut bonus = unit.stat(cstat::ITEM_ALLSKILLS).wrapping_add(shrine);
    let own_class = unit.kind == UNIT_PLAYER && row.charclass == unit.class_id;
    if own_class {
        bonus = bonus.wrapping_add(unit.stat(layer(unit.class_id, cstat::ADDCLASSSKILLS)));
        if row.skill_page != 0 {
            let tab = unit.class_id * 8 + i32::from(row.skill_page) - 1;
            bonus = bonus.wrapping_add(unit.stat(layer(tab, cstat::ITEM_ADDSKILL_TAB)));
        }
    }
    let nonclass = unit.stat(layer(skill_id, cstat::NONCLASSSKILL));
    let capped = own_class || (unit.kind != UNIT_PLAYER && base > 0);
    bonus = bonus.wrapping_add(if capped { nonclass.min(3) } else { nonclass });
    if row.etype > 0 {
        bonus = bonus.wrapping_add(unit.stat(layer(row.etype, cstat::ITEM_ELEMSKILL)));
    }
    bonus.wrapping_add(unit.stat(layer(skill_id, cstat::ITEM_SINGLESKILL)))
}

/// End of frame: the visit flags are per frame.
pub(super) fn end_frame(st: &mut State) {
    st.combat.sorc.notified_teleports.clear();
    st.combat.visits.clear();
    st.combat.overlays.clear();
    if st.rules.native_d2r {
        let frame = st.frame;
        st.combat.native_next_hit.retain(|_, until| (until.wrapping_sub(frame) as i32) > 0);
    }
}

impl Ctx<'_> {
    fn combat_rules(&self) -> Option<&CombatRules> {
        self.st.combat.rules.as_ref()
    }

    /// Read the AI owner's current skill level on each recalculation. Even at level zero
    /// the skill contributes its base physical damage, while its attack rating is zero.
    pub(super) fn pet_skill_damage(&mut self, unit: UnitId, class: &crate::monster::tables::MonClass) -> (i32, i32, i32) {
        use crate::item::skill_select;
        use crate::monster::damage::DamageHost;

        let skill = i32::from(class.skill_damage);
        if skill <= 0 || class.id < 0 || self.u(unit).kind != UNIT_MONSTER || self.u(unit).class_id != class.id {
            return (0, 0, 0);
        }
        let Some(row) = self.combat_rules().and_then(|r| r.skills.get(skill as usize)) else { return (0, 0, 0) };
        let Some(owner) = self.ai_owner(unit) else { return (0, 0, 0) };
        // Equipment can grant an unlearned skill. A charge selected for a cast never
        // replaces the owner's own skill for the pet.
        let level = own_skill_level(self.st, self.u(owner), skill)
            .or_else(|| skill_select::skill_level(self.st, owner, skill, skill_select::OWN))
            .unwrap_or(0);
        let weapon = if row.src_dam == 0 {
            None
        } else if let Some(item) = self.active_weapon_guid(owner).and_then(|guid| self.equipped_item(guid))
            && DamageHost::weapon_handedness(self, owner) == 2
        {
            Some((item.stat(cstat::SECONDARY_MINDAMAGE), item.stat(cstat::SECONDARY_MAXDAMAGE)))
        } else {
            Some((self.u(owner).stat(stat::MINDAMAGE), self.u(owner).stat(stat::MAXDAMAGE)))
        };
        self.skill_calc(owner, |calc| {
            let min = calc.calc_min_damage_with(skill, level, weapon.map(|w| w.0)) >> 8;
            let max = calc.calc_max_damage_with(skill, level, weapon.map(|w| w.1)) >> 8;
            (min, max, calc.calc_to_hit(skill, level))
        })
    }

    /// Queue a valid overlay for the next room update (0x11). The last request each frame wins.
    pub(crate) fn set_unit_overlay(&mut self, unit: UnitId, overlay: i32) {
        let count = self.combat_rules().and_then(|r| r.overlay_count).unwrap_or(u32::MAX);
        if overlay < 0 || overlay as u32 >= count {
            return;
        }
        self.link_player_for_update(unit);
        self.um(unit).link_for_update();
        self.st.combat.overlays.insert(unit, overlay as u16);
        let frame = self.now();
        self.log(Event::Overlay { frame, unit, overlay: overlay as u16 });
    }

    fn class_record(&self, pick: impl Fn(&CombatRules) -> &Vec<AnimRecord>, class: i32) -> AnimRecord {
        self.combat_rules()
            .and_then(|r| pick(r).get(class as usize).cloned())
            .unwrap_or_else(AnimRecord::default_record)
    }

    fn skill_row(&self, skill_id: i32) -> SkillRow {
        self.combat_rules().and_then(|r| r.skills.get(skill_id as usize)).copied().unwrap_or_default()
    }

    fn missile_row(&self, id: usize) -> Option<MissileRow> {
        self.combat_rules().and_then(|r| r.missiles.get(id)).copied()
    }

    fn unported(&mut self, unit: UnitId, what: &'static str) {
        let frame = self.now();
        self.log(Event::Unported { frame, unit, what });
    }

    /// Check the caster's room at startup, after the click and any approach.
    fn town_blocks_skill(&self, player: UnitId, skill_id: i32) -> bool {
        let room = self.u(player).room.map(|room| room as usize);
        self.st.map.room_in_town(room) && !self.skill_row(skill_id).in_town()
    }

    /// Return to town idle before the start handler can spend resources or roll a hit.
    pub(super) fn cancel_town_skill(&mut self, player: UnitId, skill_id: i32) -> bool {
        if !self.town_blocks_skill(player, skill_id) {
            return false;
        }
        self.remove_kind(player, EVENT_MODE_CHANGE);
        self.st.combat.current_owner.remove(&player);
        self.set_idle_mode(player);
        true
    }

    // ---- ranged attack ----

    /// A transformed player draws the form's weapon class. The equipped bow
    /// still supplies weapon stats even when the form fights in melee.
    fn attack_bow<'a>(&self, player: UnitId, arms: &'a Arms) -> Option<&'a Equipped> {
        let bow = arms.drawn_bow()?;
        if let Some(form) = self.combat_rules()?.druid.active_form(self.u(player))
            && !matches!(&form.monster.base_weapon, b"bow" | b"xbw")
        {
            return None;
        }
        Some(bow)
    }

    /// Resolve Throw before installing the current skill and again at release.
    /// Without a carried inventory the right arm supplies the primary weapon.
    fn ordinary_throw_weapon<'a>(&self, player: UnitId, arms: &'a Arms) -> Option<&'a Equipped> {
        let weapon = if let Some(gear) = self.gear_of(player) {
            let guid = gear.throw_weapon(skill::THROW)?.guid;
            arms.weapon.iter().chain(&arms.other).find(|item| item.guid == guid)?
        } else {
            arms.weapon.as_ref()?
        };
        (weapon.profile.throwable || weapon.stat(cstat::ITEM_THROWABLE) != 0).then_some(weapon)
    }

    /// Only basic Attack can use the weapon's Magic Arrow in place of ammunition.
    /// Point attacks check before installing the current skill.
    fn check_ranged_start_ammo(&mut self, player: UnitId, skill_id: i32, weapon: &Equipped) -> bool {
        (skill_id == skill::ATTACK && weapon.stat(cstat::ITEM_MAGICARROW) != 0) || self.check_throwable_ammo(player)
    }

    /// Bow and crossbow attacks use Attack1 with the weapon frame bonus. Throws have no frame
    /// bonus. Both use the player's attack rate. Return false for melee.
    pub(super) fn bow_attack_with(&mut self, player: UnitId, target: UnitId, skill_id: i32) -> bool {
        self.bow_attack_with_hand(player, target, true, skill_id)
    }

    /// Bow/crossbow Attack, Throw or any non-Attack skill on `target` for the given hand.
    pub(super) fn bow_attack_with_hand(&mut self, player: UnitId, target: UnitId, left: bool, skill_id: i32) -> bool {
        if self.combat_rules().is_none() {
            return false;
        }
        let Some(arms) = self.st.combat.arms.get(&player).cloned() else { return false };
        if !matches!(skill_id, skill::ATTACK | skill::THROW) {
            // A skill other than Attack and Throw starts with or without a weapon.
            self.cancel_interaction(player);
            self.start_skill_hand(player, Some(target), left, skill_id, &arms);
            return true;
        }
        let class = self.u(player).class;
        let (weapon, new_mode, record, bonus) = match skill_id {
            skill::ATTACK => {
                let Some(weapon) = self.attack_bow(player, &arms) else { return false };
                if self.any_state_flag(player, shapeshift::STATE_FLAG_MELEEONLY) {
                    return false;
                }
                (weapon, pmode::ATTACK1, arms.attack.clone(), anim::player_frame_bonus(class, arms.weapon_anim_class))
            }
            skill::THROW => {
                let Some(weapon) = self.ordinary_throw_weapon(player, &arms) else { return true };
                (weapon, pmode::THROW, arms.throw.clone(), 0)
            }
            _ => unreachable!("other skills started above"),
        };
        self.cancel_interaction(player);
        self.barb_idle(player);
        let rate = self.skill_attack_rate(player, skill_id, &arms);
        let speed = anim::player_attack_speed(&record, rate);
        let frame = self.now();
        let u = self.um(player);
        u.mode = new_mode;
        u.target = Some(target);
        u.anim = AnimState::init(record, speed);
        u.do_update = true;
        self.st.combat.current_skill.insert(player, skill_id);
        self.st.combat.current_owner.remove(&player);
        self.st.combat.ranged.insert(player);
        self.st.combat.do_done.remove(&player);
        self.log(Event::Mode { frame, unit: player, mode: new_mode });
        self.remove_kind(player, EVENT_MODE_CHANGE);
        self.remove_kind(player, EVENT_END_ANIM);
        self.setup_anim_events(player, bonus);
        if !self.st.rules.native_d2r && self.u(target).kind == UNIT_MONSTER {
            self.filter_skill_target(player, target, false);
            if self.u(player).target.is_none() {
                // A unit click leaves SP1 intact. Aim at that point even if a
                // previous point cast left different coordinates in the cursor.
                let [x, y] = self.u(player).path.walk_target;
                self.st.combat.sorc.cursor.insert(player, (i32::from(x), i32::from(y)));
            }
        }
        if self.cancel_town_skill(player, skill_id) {
            return true;
        }
        // Check the active skill's ammunition at start. Upkeep may reload a stack, but the
        // failed action must not fire from its replacement or fall through to melee.
        if !self.check_ranged_start_ammo(player, skill_id, weapon) {
            self.remove_kind(player, EVENT_MODE_CHANGE);
            self.set_idle_mode(player);
        }
        true
    }

    /// A basic swing consumes the first action marker even if its target has vanished.
    pub(super) fn player_mode_event(&mut self, player: UnitId, kind: i32, data: i32) {
        if self.bow_marker(player, kind, data)
            || self.u(player).mode != pmode::ATTACK1
            || self.st.combat.current_skill.get(&player) != Some(&skill::ATTACK)
        {
            return;
        }
        self.st.combat.seq_data.insert(player, data);
        if matches!(kind, 1 | 2) && self.st.combat.do_done.insert(player) && self.get_target_ex(player).is_some() {
            self.melee_attack_effect(player, skill::ATTACK);
        }
    }

    /// Save the sequence frame, then run the skill on marker 1 or 2 unless it already ran. Return
    /// false for melee Attack.
    pub(super) fn bow_marker(&mut self, player: UnitId, kind: i32, data: i32) -> bool {
        if !self.st.combat.ranged.contains(&player) || !matches!(self.u(player).mode, 7 | 8 | 10..=16 | pmode::SEQUENCE) {
            return false;
        }
        self.st.combat.seq_data.insert(player, data);
        // Movement precedes the skill effect. Completing the path forces the effect even
        // on a marker that would otherwise skip it.
        let forced = self.charge_movement(player) || self.leap_movement(player);
        if forced || (kind == 1 || kind == 2) && !self.st.combat.do_done.contains(&player) {
            let current = self.st.combat.current_skill.get(&player).copied();
            // Decided before release: spending the last ammunition can change the arms and mode.
            let weapon_release = current.is_some_and(|s| self.releases_weapon_missile(player, s));
            let prev_weapon_owner = std::mem::replace(
                &mut self.st.combat.weapon_missile_owner,
                weapon_release.then_some(player),
            );
            match current {
                Some(skill::ATTACK) => {
                    self.st.combat.do_done.insert(player);
                    self.shoot_arrow(player);
                }
                Some(skill::THROW) => {
                    self.throw(player);
                }
                Some(other) => {
                    // A primary missile spawn or Multiple Shot marks the skill as executed.
                    if self.skill_row(other).srvmissile[0] >= 0 {
                        self.st.combat.do_done.insert(player);
                    }
                    self.spawn_missile_function(player, other);
                    // Arm the periodic timer with the attacking skill and level.
                    let level = skill_level(self.st, self.u(player), other);
                    self.set_periodic_skill_timer(player, other, level, false);
                }
                None => {}
            }
            self.st.combat.weapon_missile_owner = prev_weapon_owner;
        }
        true
    }

    /// Whether a missile launched by this action comes from the wielded weapon, not a spell.
    fn releases_weapon_missile(&self, player: UnitId, skill_id: i32) -> bool {
        match self.u(player).mode {
            pmode::THROW => true,
            pmode::ATTACK1 | pmode::ATTACK2 => self.st.combat.arms.get(&player).is_some_and(|arms| self.attack_bow(player, arms).is_some()),
            pmode::CAST => false,
            _ => self.skill_row(skill_id).thrown_gate,
        }
    }

    /// Item event 8 (`domissileattack`), once per weapon launch.
    fn dispatch_missile_attack(&mut self, attacker: UnitId) {
        let other = self.get_target_ex(attacker).map_or(skill_sor::Other::None, skill_sor::Other::Unit);
        self.dispatch_sorc_events(EVENT_DO_MISSILE_ATTACK, attacker, other, None);
    }

    /// Use the largest bonus across matching item type layers. Thrown skills with thrown weapons
    /// use stat `345 + kind`, others use `342 + kind`.
    pub(crate) fn item_bonus(&self, player: UnitId, weapon: &WeaponProfile, kind: u32) -> i32 {
        let skill_id = self.st.combat.current_skill.get(&player).copied().unwrap_or(skill::ATTACK);
        let gate = weapon.throwable && self.skill_row(skill_id).thrown_gate;
        let id = if gate { cstat::ITEM_THROWN_BONUS } else { cstat::ITEM_BONUS } + kind;
        let u = self.u(player);
        weapon.types.iter().map(|&t| u.stat(layer(t, id))).max().unwrap_or(0)
    }

    /// Find the equipped arm item by GUID for damage calculations.
    pub(crate) fn equipped_item(&self, guid: u32) -> Option<&Equipped> {
        self.st.combat.arms.values().flat_map(|a| a.weapon.iter().chain(a.other.iter())).find(|w| w.guid == guid)
    }

    /// Prefer a magic arrow without ammunition, then an explosive arrow, otherwise a crossbow bolt
    /// or bow arrow.
    fn shoot_arrow(&mut self, player: UnitId) {
        let Some(arms) = self.st.combat.arms.get(&player) else { return };
        let Some(weapon) = self.attack_bow(player, arms) else { return };
        if weapon.profile.is_a(ITYPE_MISSILE_POTION) {
            return;
        }
        let u = self.u(player);
        let (magic, explosive) = (u.stat(cstat::ITEM_MAGICARROW), u.stat(cstat::ITEM_EXPLOSIVEARROW));
        let plain = if arms.weapon_anim_class == 7 { missile::BOLT } else { missile::ARROW };
        let (id, level) = if magic > 0 {
            (missile::MAGIC_ARROW, magic)
        } else if explosive > 0 {
            (missile::EXPLOSIVE_ARROW, explosive)
        } else {
            (plain, skill_level(self.st, self.u(player), skill::ATTACK))
        };
        self.creating_a_missile(player, id, skill::ATTACK, level, id != missile::MAGIC_ARROW);
    }

    /// Throw the weapon's missile type using ammunition and apply thrown hit and damage bonuses.
    fn throw(&mut self, player: UnitId) {
        let Some(arms) = self.st.combat.arms.get(&player) else { return };
        let Some(weapon) = self.ordinary_throw_weapon(player, arms) else { return };
        // Spending the last item can replace either arm before missile creation.
        let profile = weapon.profile.clone();
        self.st.combat.do_done.insert(player);
        let level = skill_level(self.st, self.u(player), skill::THROW);
        let id = profile.missile_type as usize;
        let launched = if profile.is_a(ITYPE_MISSILE_POTION) {
            self.create_missile_from_unit(player, id, skill::THROW, level, true)
        } else {
            self.creating_a_missile(player, id, skill::THROW, level, true)
        };
        let Some(guid) = launched else { return };
        let tohit = self.item_bonus(player, &profile, 0);
        let damage = self.item_bonus(player, &profile, 1);
        if let Some(flight) = self.st.combat.flights.get_mut(&guid) {
            flight.tohit += tohit;
            *flight.stats.entry(cstat::DAMAGEPERCENT).or_default() += damage;
        }
    }

    /// A unit order preserves SP1. If the target left during the windup, the most
    /// recent walk may have replaced the cursor from an earlier point cast.
    pub(super) fn ranged_release_aim(&mut self, player: UnitId) -> (i32, i32) {
        let tracked = if self.u(player).kind == UNIT_PLAYER {
            self.u(player).target.is_some()
        } else {
            self.u(player).path.dynamic.as_ref().is_some_and(|p| p.target_unit.is_some())
        };
        if !tracked {
            self.target_or_cursor(player)
        } else if let Some(target) = self.get_target_ex(player) {
            self.u(target).pos
        } else {
            let path = &self.u(player).path;
            let [x, y] = path.dynamic.as_ref().map_or(path.walk_target, |p| p.target);
            (i32::from(x), i32::from(y))
        }
    }

    /// Require a target or cursor position with both coordinates nonzero before consuming
    /// ammunition and launching.
    fn creating_a_missile(&mut self, player: UnitId, id: usize, skill_id: i32, level: i32, consume: bool) -> Option<u32> {
        let aim = self.ranged_release_aim(player);
        self.launch_aimed_missile(player, id, skill_id, level, consume, aim)
    }

    fn launch_aimed_missile(&mut self, player: UnitId, id: usize, skill_id: i32, level: i32, consume: bool, aim: (i32, i32)) -> Option<u32> {
        let frame = self.now();
        if aim.0 == 0 || aim.1 == 0 {
            return None;
        }
        let mut quantity = 0;
        if consume {
            quantity = self.remove_quantity_on_use(player);
            if quantity <= 0 {
                self.st.combat.events.push(MissileEvent::Empty { frame, owner: player });
                return None;
            }
        }
        let args = MissileArgs { id, skill: skill_id, level, origin: None, aim, activate: None, flag2: false, quantity: quantity - 1, velocity: None, frames: None, sub_loop: None };
        self.creating_missile(player, &args)
    }

    /// Launch from the owner toward the target or cursor (flags 0x420). Players consume ammunition.
    /// Flag 0x400 starts thrown potions at the distance frame.
    pub(super) fn create_missile_from_unit(&mut self, player: UnitId, id: usize, skill_id: i32, level: i32, consume: bool) -> Option<u32> {
        let frame = self.now();
        let aim = self.ranged_release_aim(player);
        if aim.0 == 0 || aim.1 == 0 {
            return None;
        }
        let mut quantity = 0;
        if consume && self.u(player).kind == UNIT_PLAYER {
            quantity = self.remove_quantity_on_use(player);
            if quantity <= 0 {
                self.st.combat.events.push(MissileEvent::Empty { frame, owner: player });
                return None;
            }
        }
        let args = MissileArgs { id, skill: skill_id, level, origin: None, aim, activate: None, flag2: false, quantity: quantity - 1, velocity: None, frames: None, sub_loop: None };
        let guid = self.creating_missile(player, &args)?;
        self.create_missile_from_unit_frames(guid, aim);
        Some(guid)
    }

    /// For bows and crossbows, search grids 4 then 5 for stackable or throwable ammunition. Other
    /// attacks consume the active weapon.
    fn remove_quantity_on_use(&mut self, player: UnitId) -> i32 {
        let active_guid = self.active_weapon_guid(player);
        let Some(arms) = self.st.combat.arms.get(&player) else { return 0 };
        let Some(active) = [arms.weapon.as_ref(), arms.other.as_ref()].into_iter().flatten().find(|w| Some(w.guid) == active_guid) else {
            return 0;
        };
        let any = active.profile.is_a(ITYPE_BOW) || active.profile.is_a(ITYPE_CROSSBOW);
        let active_guid = active.guid;
        for slot in [false, true] {
            let item = if slot { arms.other.as_ref() } else { arms.weapon.as_ref() };
            let Some(item) = item else { continue };
            if !(any || item.guid == active_guid) {
                continue;
            }
            if item.profile.stackable || item.profile.throwable || item.stat(cstat::ITEM_THROWABLE) != 0 {
                return self.bow_decrease_quantity(player, slot);
            }
        }
        0
    }

    /// Decrement quantity, refresh the timer, send 0x3E, refill missing durability and check
    /// depletion. Return the new quantity plus one or zero for an empty stack.
    fn bow_decrease_quantity(&mut self, player: UnitId, other: bool) -> i32 {
        let client = self.u(player).client;
        let Some(arms) = self.st.combat.arms.get_mut(&player) else { return 0 };
        let Some(item) = (if other { arms.other.as_mut() } else { arms.weapon.as_mut() }) else { return 0 };
        let old = item.stat(cstat::QUANTITY);
        let new = (old - 1).max(0);
        item.stats.insert(cstat::QUANTITY, new);
        let guid = item.guid;
        let replenish = item.stat(cstat::ITEM_REPLENISH_QUANTITY);
        let (durability, max_durability) = (item.stat(cstat::DURABILITY), item.stat(cstat::MAXDURABILITY));
        if durability != max_durability {
            item.stats.insert(cstat::DURABILITY, max_durability);
        }
        // Carried stacks use the inventory timer, which also restores broken equipment.
        let frame = self.now();
        if item_bridge::carried_client(self.st, player).is_some() && let Some(loot) = self.st.loot.as_mut() {
            loot.refresh_quantity_at_rate(guid, replenish, frame);
        } else {
            self.refresh_quantity(guid, replenish);
        }
        self.mirror_item_stat(player, guid, cstat::QUANTITY, new);
        if durability != max_durability {
            self.mirror_item_stat(player, guid, cstat::DURABILITY, max_durability);
        }
        if let Some(client) = client {
            self.st.combat.direct.push((client, update_item_stats(guid, true, cstat::QUANTITY, new as u32, 0)));
            if durability != max_durability {
                self.st.combat.direct.push((client, update_item_stats(guid, true, cstat::DURABILITY, max_durability as u32, 0)));
            }
        }
        if new == 0 {
            self.check_weapon_quantity(player);
        }
        if old > 0 { new + 1 } else { 0 }
    }

    /// With quantity replenishment and no existing timer, schedule the next tick at `frame + 2500 /
    /// rate + 1`.
    fn refresh_quantity(&mut self, guid: u32, rate: i32) {
        if rate == 0 || self.timers.pending(TimerFamily::Item, guid, EVENT_STAT_REGEN) != 0 {
            return;
        }
        let at = (0x9C4 / rate + 1) + self.now() as i32;
        self.timers.schedule(TimerFamily::Item, guid, EVENT_STAT_REGEN, at, 0, 0);
    }

    /// Add one up to maxstack, update the owner with 0x3E and reschedule after `max(2500 / rate +
    /// 1, 0x7D)` frames.
    pub(super) fn item_timer(&mut self, guid: u32, kind: u8) {
        if kind != EVENT_STAT_REGEN {
            return;
        }
        let frame = self.now();
        let mut found = None;
        for (&player, arms) in &mut self.st.combat.arms {
            for item in [arms.weapon.as_mut(), arms.other.as_mut()].into_iter().flatten() {
                if item.guid == guid {
                    found = Some((player, item));
                }
            }
            if found.is_some() {
                break;
            }
        }
        let Some((player, item)) = found else { return };
        if !item.profile.stackable {
            return;
        }
        let rate = item.stat(cstat::ITEM_REPLENISH_QUANTITY);
        if rate == 0 {
            return;
        }
        let new = item.stat(cstat::QUANTITY) + 1;
        if new > item.profile.max_stack {
            return;
        }
        item.stats.insert(cstat::QUANTITY, new);
        self.mirror_item_stat(player, guid, cstat::QUANTITY, new);
        let client = self.st.units[player as usize].client;
        if let Some(client) = client {
            self.st.combat.direct.push((client, update_item_stats(guid, true, cstat::QUANTITY, new as u32, 0)));
        }
        self.st.combat.events.push(MissileEvent::Replenish { frame, item: guid, quantity: new });
        let delay = (0x9C4 / rate + 1).max(0x7D);
        self.timers.schedule(TimerFamily::Item, guid, EVENT_STAT_REGEN, frame as i32 + delay, 0, 0);
    }

    /// The Compelling Orb issues a mode command even if its destination is gone. Orb Mist
    /// carries the destination object's GUID separately from its flight coordinates.
    pub(crate) fn launch_quest_orb(&mut self, owner: UnitId, target: Option<(u32, [i32; 2])>) -> bool {
        const ORB_MIST: i32 = 368;
        self.lifecycle_transition(owner, crate::monster::ai::init_mode_change(0), true);
        let Some((object, [x, y])) = target else { return false };
        let Some(guid) = self.launch_quest_missile(owner, ORB_MIST, (x, y)) else { return false };
        self.st.combat.set_missile_target_x(guid, object);
        true
    }

    /// Missile paths search only the starting room and its listed neighbors.
    fn nearby_missile_room(&self, from: RoomId, at: (i32, i32)) -> Option<RoomId> {
        let map = &self.st.map;
        if !map.room_contains(Some(from), at.0, at.1) && map.adjacent.get(from).is_none_or(Vec::is_empty) {
            return None;
        }
        map.find_better_nearby_room(Some(from), at.0, at.1)
    }

    /// Keep the stones' room active until the stationary effect attempts its portal.
    pub(crate) fn launch_cairn_stones(&mut self, owner: UnitId, at: (i32, i32)) -> Option<(u32, RoomId)> {
        let room = self.nearby_missile_room(self.u(owner).room? as usize, at)?;
        let class = crate::quest::a1q4::MISSILE_CAIRNSTONES;
        let guid = self.create_missile_at_target(owner, class, 0, 1, at)?;
        // A position-only lookup can select the same coordinates in another act.
        self.st.combat.flights.get_mut(&guid)?.room = Some(room);
        self.toggle_room_portal_flag(Some(room), true);
        Some((guid, room))
    }

    /// Baal's stationary effect starts at the death cell and keeps the table lifetime.
    pub(super) fn launch_baal_death_effect(&mut self, owner: UnitId, at: (i32, i32)) -> Option<(u32, RoomId)> {
        let from = self.u(owner).room? as usize;
        let room = self.st.map.find_better_nearby_room(Some(from), at.0, at.1)?;
        let class = crate::quest::a5q6::MISSILE_BAALFX_CONTROL;
        let guid = self.create_missile_at_target(owner, class, 0, 1, at)?;
        // Different acts can share coordinates. Keep the room resolved from Baal's act.
        self.st.combat.flights.get_mut(&guid)?.room = Some(room);
        self.st.combat.extra.portal_rooms.insert(room);
        Some((guid, room))
    }

    /// Launch a level-one effect from its owner and set its lifetime from the distance to the aim.
    pub(super) fn launch_quest_missile(&mut self, owner: UnitId, class: i32, aim: (i32, i32)) -> Option<u32> {
        let args = MissileArgs { quantity: 0, ..skill_sor::missile_args(class, 0, 1, None, aim) };
        let guid = self.creating_missile(owner, &args)?;
        self.create_missile_from_unit_frames(guid, aim);
        Some(guid)
    }

    /// Point launch (flags 0x21) assigns a GUID and uses one game draw for the seed. Set velocity,
    /// range and activation before damage stats and pierce.
    pub(crate) fn creating_missile(&mut self, player: UnitId, args: &MissileArgs) -> Option<u32> {
        let owner = missile_owner(self.st, player)?;
        let (id, level, quantity) = (args.id, args.level, args.quantity);
        let mut aim = args.aim;
        let Some(row) = self.missile_row(id) else {
            self.unported(player, "missile row outside Missiles.txt");
            return None;
        };
        // Standalone areas share one grid across logical rooms. A detached owner
        // still has no starting room, even if its old coordinates are on that grid.
        let owner_room = owner.room?;
        let from = if !self.st.map_rooms && self.st.map.rooms.len() == 1 { 0 } else { owner_room as usize };
        let origin = args.origin.unwrap_or(owner.pos);
        let room = self.nearby_missile_room(from, origin)?;
        let frame = self.now();
        let slow_state = self.slow_missiles_state(&owner.states);
        let (velocity, max_velocity) = slowed_missile_velocity(&row, level, args.velocity, &owner.states, slow_state);
        if velocity != 0 {
            if aim == origin {
                aim = (aim.0 + 1, aim.1 + 1);
            }
            if (aim.0 - origin.0).abs() >= 100 || (aim.1 - origin.1).abs() >= 100 {
                return None;
            }
        }
        let guid = match self.st.combat.missile_counter.wrapping_add(1) {
            0 => 1,
            g => g,
        };
        self.st.combat.missile_counter = guid;
        let mut seed = Seed::from_words(self.st.combat.game_seed.draw(), 666);
        // Flag 0x8000 overrides total frames. Flag 8 adds the loop span times the multiplier for
        // looping missiles.
        let range = match args.frames {
            Some(frames) => frames,
            None => {
                let mut range = match row.range_calc {
                    Some(offset) => self.eval_missile_calc(player, Some(&mut seed), offset, &row, level),
                    None => row.lev_range * level + row.range,
                };
                if let Some(mult) = args.sub_loop
                    && row.sub_loop
                {
                    range += (row.sub_stop - row.sub_start) * mult;
                }
                range
            }
        };
        let (damage, unported) = self.evaluate_for(player, &row, args.skill, level);
        for what in unported {
            self.unported(player, what);
        }
        let (mut stats, mut unit_flags) = set_damage_stats(&damage, level);
        if args.flag2 {
            unit_flags |= 2;
        }
        // Snapshot the owner's active monster-type bonuses, including equipment, at launch.
        for (ty, value) in self.stat_bonus_layers(player, damage::stat::ITEM_DAMAGE_VS_MONTYPE) {
            stats.insert(layer(i32::from(ty), cstat::DAMAGE_VS_MONTYPE), value);
        }
        stats.insert(cstat::DAMAGE_FRAMERATE, row.damage_rate);
        // Calculate the missile's remaining pierces.
        if row.flags & 0x04 != 0 {
            let u = self.u(player);
            let pierce = u.stat(cstat::SKILL_PIERCE) + u.stat(cstat::ITEM_PIERCE);
            if pierce != 0 {
                let mut pierce_seed = Seed::from_words(u.stat(cstat::PIERCE_IDX) as u32, 666);
                let mut count = 0;
                while count < 4 && ((pierce_seed.draw() % 100) as i32) < pierce {
                    count += 1;
                }
                stats.insert(cstat::PIERCE_IDX, count);
            }
        }
        let radius = row.radius_calc.map_or(0, |offset| {
            self.eval_missile_calc(player, Some(&mut seed), offset, &row, level).clamp(0, 0x7fff)
        });
        let mut flight = Flight {
            owner: player,
            missile: id,
            seed,
            fixed: center(origin),
            direction: if velocity == 0 { (0, 0) } else { direction(origin, aim) },
            velocity,
            max_velocity,
            acceleration: row.accel,
            acceleration_counter: 0,
            remaining: range,
            radius,
            activation: range - args.activate.unwrap_or(row.activate),
            saved: Vec::new(),
            last_contact: Some(player),
            room: Some(room),
            standalone_room: owner_room,
            check_room: false,
            room_link: crate::unit_guids::next_room_link(),
            stats,
            unit_flags,
            tohit: 0,
            weapon_copy: None,
            skill: args.skill,
            level,
            moved: false,
            total: range,
            target_xy: (0, 0),
            sp1: (i32::from(aim.0 as i16), i32::from(aim.1 as i16)),
            target: None,
            path: None,
            gfx: 0,
        };
        if velocity != 0 {
            flight.record_direct_path(&self.st.map);
        }
        if flight.has_path_footprint(&row, self.st.rules.native_d2r) {
            self.st.map.add_width(Some(room), origin.0, origin.1, row.size, COLLIDE_MISSILE);
        }
        self.st.combat.flights.insert(guid, flight);
        // Dispatch unique missile modifiers after any creation callback.
        if !self.st.combat.summon.defer_missile_umod {
            self.umod_dispatch_missile(player, guid);
        }
        if !self.native_area_missile(id, args.skill, row.srv_do_func)
            && !(self.st.rules.native_d2r && (skill_bind::channel_missile(args.skill, id, row.srv_do_func)
                || skill_warlock_weapon::echo_missile(args.skill, &row)
                || skill_fire::wave_handler(args.skill, id, row.srv_do_func)))
        {
            self.missile_do_created(player, &row);
        }
        // Recurring missile timers start on the next missile pass.
        self.timers.schedule(TimerFamily::Missile, guid, 0, -1, 0, 0);
        self.st.combat.events.push(MissileEvent::Launch { frame, guid, owner: player, missile: id, quantity, aim });
        if self.st.combat.weapon_missile_owner == Some(player) {
            let active = self.st.combat.weapon_missile_owner.take();
            self.dispatch_missile_attack(player);
            self.st.combat.weapon_missile_owner = active;
        }
        Some(guid)
    }

    /// The active state among those the skill table uses to slow missiles.
    fn slow_missiles_state(&self, states: &UnitStates) -> Option<u32> {
        let skills = &self.combat_rules()?.skills;
        if skills.is_empty() {
            return Some(STATE_SLOW_MISSILES);
        }
        skills.iter()
            .filter(|r| r.srvdofunc == 6 && r.aurastat0 == cstat::SKILL_HANDOFATHENA as i32 && r.auratargetstate >= 0)
            .map(|r| r.auratargetstate as u32)
            .find(|&state| states.get(state))
    }

    fn native_area_missile(&self, id: usize, skill: i32, func: i32) -> bool {
        self.st.rules.native_d2r && (skill_miasma::handles(id, func) || skill_sigil::handles(skill, func))
    }

    /// Count all missile variants of a skill together. Keep the newest
    /// launches, including across a wrap of the missile counter.
    fn limit_skill_missiles(&mut self, owner: UnitId, skill: i32, guid: u32, limit: i32) {
        if limit <= 0 {
            return;
        }
        let mut older: Vec<_> = self.st.combat.flights.iter()
            .filter(|&(&id, f)| id != guid && f.owner == owner && f.skill == skill)
            .map(|(&id, f)| (id, cell(f.fixed)))
            .collect();
        older.sort_by_key(|&(id, _)| guid.wrapping_sub(id));
        for (id, at) in older.into_iter().skip(limit as usize - 1) {
            self.retire(id, at, Retire::Expired);
        }
    }

    /// Run the callback before unique modifiers so a path callback can reseed the missile before
    /// modifier 27 draws.
    pub(crate) fn creating_missile_with(&mut self, owner: UnitId, args: &MissileArgs, f: impl FnOnce(&mut Self, u32)) -> Option<u32> {
        let outer = std::mem::replace(&mut self.st.combat.summon.defer_missile_umod, true);
        let guid = self.creating_missile(owner, args);
        self.st.combat.summon.defer_missile_umod = outer;
        let guid = guid?;
        f(self, guid);
        self.umod_dispatch_missile(owner, guid);
        Some(guid)
    }

    pub(super) fn create_missile_from_unit_frames(&mut self, guid: u32, aim: (i32, i32)) {
        let Some(flight) = self.st.combat.flights.get(&guid) else { return };
        let origin = self.u(flight.owner).pos;
        self.set_missile_distance_frames(guid, origin, aim);
    }

    /// Flag 0x400 sets only the current frame. Measure from the launch point, which
    /// can be a parent missile. Zero distance counts as one and zero speed gives frame zero.
    pub(crate) fn set_missile_distance_frames(&mut self, guid: u32, origin: (i32, i32), aim: (i32, i32)) {
        let Some(flight) = self.st.combat.flights.get_mut(&guid) else { return };
        let distance = skill_sor::distance_to_xy(origin, aim).max(1) as u32;
        let step = (flight.velocity as u32) << 4;
        let frames = if step != 0 { (distance << 16) / step } else { 0 };
        flight.remaining = (frames as i32).clamp(-0x8000, 0x7FFF);
    }

    /// Monster equipment and saved hireling inventories share the same body slots.
    pub(super) fn monster_gear(&self, unit: UnitId) -> Option<crate::item::skill_use::Gear<'_>> {
        let loot = self.st.loot.as_ref()?;
        let items = self.st.combat.summon.equipment.get(&unit).or_else(|| {
            loot.hirelings.iter().find(|h| h.guid == self.u(unit).guid).map(|h| &h.inventory.items)
        })?;
        Some(crate::item::skill_use::Gear { tables: &loot.data.tables, items, class_id: self.u(unit).class_id, primary: None, skills: &[] })
    }

    /// Melee attacks use the skill's selected hand. Missiles take the first usable arm.
    pub(super) fn monster_melee_weapon(&self, unit: UnitId) -> Option<u32> {
        let mut gear = self.monster_gear(unit)?;
        let dual = crate::item::stats::monster_can_dual_wield(gear.class_id);
        if dual {
            gear.primary = crate::item::stats::monster_primary_weapon(gear.tables, gear.items);
        }
        let skill = self.st.combat.current_skill.get(&unit).copied();
        let selection = skill.and_then(|s| self.combat_rules()?.skills.get(s as usize)).map(|row| row.weapsel);
        let left = skill.is_some_and(|s| self.mon_skill_flags(unit, s) & 0x2000 != 0);
        let frame = self.u(unit).anim.seq.as_ref().map_or(0, |seq| seq.frame >> 8);
        gear.select_weapon(dual, selection, left, frame).map(|item| item.guid)
    }

    pub(super) fn damage_weapon_profile(&self, unit: UnitId, guid: u32) -> Option<std::borrow::Cow<'_, WeaponProfile>> {
        use std::borrow::Cow;

        if self.u(unit).kind == UNIT_MONSTER {
            let gear = self.monster_gear(unit)?;
            let item = gear.items.iter().find(|item| item.guid == guid)?;
            return WeaponProfile::from_tables(gear.tables, item.class_id).map(Cow::Owned);
        }
        self.equipped_item(guid).map(|item| Cow::Borrowed(&item.profile))
    }

    fn monster_missile_weapons(&self, unit: UnitId) -> (Option<WeaponProfile>, Option<WeaponProfile>) {
        let Some(gear) = self.monster_gear(unit) else { return (None, None) };
        let Some((weapon, loc, _)) = gear.weapon_info() else { return (None, None) };
        let profile = WeaponProfile::from_tables(gear.tables, weapon.class_id);
        let opposite = gear.other_hand(loc).and_then(|i| WeaponProfile::from_tables(gear.tables, i.class_id));
        (profile, opposite)
    }

    /// Compute damage from owner stats, equipment, seed, synergy formulas and optional parent
    /// missile.
    fn evaluate_for(&mut self, player: UnitId, row: &MissileRow, skill_id: i32, level: i32) -> (MissileDamage, Vec<&'static str>) {
        use crate::monster::damage::DamageHost;

        // A missile switches the active damage lists without resetting them after launch.
        self.recalc_dual_wield_weapon_stats(player, 0);
        let skill = row.damage_skill(skill_id).map(|s| self.skill_damage(player, s, level));
        let (weapon, other) = if self.u(player).kind == UNIT_MONSTER {
            self.monster_missile_weapons(player)
        } else {
            let arms = self.st.combat.arms.get(&player);
            let right = arms.and_then(|a| a.weapon.as_ref());
            let left = arms.and_then(|a| a.other.as_ref());
            let (weapon, other) = match self.active_weapon_guid(player) {
                Some(id) if right.is_some_and(|w| w.guid == id) => (right, left),
                Some(id) if left.is_some_and(|w| w.guid == id) => (left, right),
                _ => (None, None),
            };
            (weapon.map(|w| w.profile.clone()), other.map(|w| w.profile.clone()))
        };
        let bonus = weapon.as_ref().map_or([0; 3], |w| [0, self.item_bonus(player, w, 1), self.item_bonus(player, w, 2)]);
        let miss_code = self.combat_rules().map(|r| r.miss_code.clone()).unwrap_or_default();
        let (rows, skill_code) = self.combat_rules().map_or_else(Default::default, |r| (r.skills.clone(), r.skill_code.clone()));
        let class = self.u(player).class;
        let merc = self.is_hireling(player);
        let mut seed = self.u(player).seed.clone();
        let parent_guid = self.st.combat.source_missile;
        let mut parent_state = parent_guid
            .and_then(|g| self.st.combat.flights.get(&g))
            .map(|f| (f.stats.clone(), f.seed.clone()));
        let mut fallback_seed = seed.clone();
        let (damage, unported) = {
            let mut view = skill_cast::UnitView::new(self.st, player);
            // Stat reads and synergy calculations take turns using the same unit view.
            // This includes combat, passive and item lists once at launch.
            let calc = std::cell::RefCell::new(skills::SkillCalc::new(&rows, &skill_code, &mut view));
            let read = |id| calc.borrow().unit.stat(id);
            let owner = Owner { stat: &read, class, weapon: weapon.as_ref(), other: other.as_ref(), bonus, skill, merc };
            let mut skill_eval = |skill, code| calc.borrow_mut().missile_skill_param(row.skill, level, skill, code);
            let d = if let Some((ref pstats, ref mut pseed)) = parent_state {
                let pread = |id: u32| pstats.get(&id).copied().unwrap_or(0);
                evaluate_missile_formula_with(
                    row,
                    level,
                    &owner,
                    &mut seed,
                    Some(&miss_code),
                    Some(&mut skill_eval),
                    Some(SourceUnit { stat: &pread, seed: pseed }),
                )
            } else {
                let d = evaluate_missile_formula_with(
                    row,
                    level,
                    &owner,
                    &mut seed,
                    Some(&miss_code),
                    Some(&mut skill_eval),
                    Some(SourceUnit { stat: &read, seed: &mut fallback_seed }),
                );
                if row.src_damage == 0 && row.src_miss_dmg != 0 && owner.skill.is_none() {
                    seed = fallback_seed;
                }
                d
            };
            (d, calc.into_inner().unported)
        };
        self.um(player).seed = seed;
        if let (Some(g), Some((_, pseed))) = (parent_guid, parent_state)
            && let Some(f) = self.st.combat.flights.get_mut(&g)
        {
            f.seed = pseed;
        }
        (damage, unported)
    }

    fn retire(&mut self, guid: u32, at: (i32, i32), why: Retire) {
        self.timers.cancel(TimerFamily::Missile, guid, 0);
        // A path can retire without a hit. Its last position can also be past the hit cell.
        if let Some(flight) = self.st.combat.flights.remove(&guid)
            && let Some(row) = self.st.combat.rules.as_ref().and_then(|r| r.missiles.get(flight.missile))
            && (flight.has_path_footprint(row, self.st.rules.native_d2r) || (why == Retire::Town && row.collision))
        {
            let (x, y) = cell(flight.fixed);
            self.st.map.remove_width(flight.room, x, y, row.size, COLLIDE_MISSILE);
        }
        let frame = self.now();
        self.st.combat.events.push(MissileEvent::Retire { frame, guid, cell: at, why });
    }

    #[cfg(test)]
    pub(super) fn missile_step(&mut self, guid: u32) {
        self.missile_step_with(guid, &mut |_, _, _, _| {});
    }

    /// Relink the moving flight before this step can hit or expire. Missiles only
    /// have an assignment for clients gaining sight of them, never a removal.
    fn transfer_missile(&mut self, guid: u32, flight: &mut Flight, room: RoomId) {
        let old = flight.room.replace(room);
        flight.room_link = crate::unit_guids::next_room_link();
        let frame = self.now();
        self.st.combat.events.push(MissileEvent::Room { frame, guid, room });

        let Some(game) = self.game.as_deref_mut() else { return };
        let Some(packet) = missile_assignment(self.st, flight) else { return };
        flush_direct(self.st, game);
        let bytes = d2_gs::d2gs_messages::ServerMessage::Missile(packet).encode();
        for client in &mut game.clients {
            let holds = |id: RoomId| client.room == Some(id as u32) || client.adjacent_rooms.contains(&(id as u32));
            if holds(room) && !old.is_some_and(holds) {
                client.queue_packet(&bytes);
            }
        }
    }

    /// Town permission applies to the missile alone. A registered player's retreat
    /// ends the flight, and SrcTown extends that check to nonplayer owners.
    fn town_blocks_missile(&self, flight: &Flight, row: &MissileRow) -> bool {
        const TOWN: u32 = 1 << 10;
        const SRC_TOWN: u32 = 1 << 11;
        let map = &self.st.map;
        let blocked_owner = missile_owner(self.st, flight.owner).is_some_and(|owner| {
            (owner.kind == UNIT_PLAYER || row.flags & SRC_TOWN != 0)
                && map.room_in_town(owner.room.map(|r| r as usize))
        });
        blocked_owner || (row.flags & TOWN == 0 && map.room_in_town(flight.room))
    }

    /// Step, check range and room, then test each entered cell once active. A wall or leaving the
    /// area ends flight.
    pub(super) fn missile_step_with(&mut self, guid: u32, tower_chest: &mut super::TimerChestHandler<'_>) {
        let Some(mut flight) = self.st.combat.flights.get(&guid).cloned() else {
            self.timers.cancel(TimerFamily::Missile, guid, 0);
            return;
        };
        let Some(row) = self.missile_row(flight.missile) else { return };
        // A step entering town completes normally. Check its new room on the next timer,
        // before even stationary effects or trail spawns run.
        if self.town_blocks_missile(&flight, &row) {
            return self.retire(guid, cell(flight.fixed), Retire::Town);
        }
        let prev_src = std::mem::replace(&mut self.st.combat.source_missile, Some(guid));
        if row.srv_do_func == 2 {
            self.poison_trail(guid, &flight, &row);
        }
        let miasma = self.st.rules.native_d2r && skill_miasma::handles(flight.missile, row.srv_do_func);
        if self.st.rules.native_d2r && skill_bind::channel_missile(flight.skill, flight.missile, row.srv_do_func) {
            self.bind_missile_step(guid, flight, &row);
            self.st.combat.source_missile = prev_src;
            return;
        } else if miasma {
            self.miasma_step(guid, &mut flight, &row);
        } else if self.st.rules.native_d2r && skill_sigil::handles(flight.skill, row.srv_do_func) {
            self.sigil_step(guid, &mut flight, &row);
        } else if self.st.rules.native_d2r && skill_fire::wave_handler(flight.skill, flight.missile, row.srv_do_func) {
            if self.wave_step(guid, &flight, &row) {
                self.st.combat.source_missile = prev_src;
                return;
            }
        } else if row.srv_do_func == 18 {
            // Lend the host its game view just for the inline chest effects.
            let game = self.game.take();
            self.tower_chest_spawner(guid, &flight, &row, &mut |st, room, effect| {
                tower_chest(st, game.as_deref(), room, effect);
            });
            self.game = game;
        } else {
            self.missile_do_before(guid, &row);
        }
        self.st.combat.source_missile = prev_src;
        match self.st.combat.flights.get(&guid) {
            Some(f) => flight = f.clone(),
            None => return,
        }
        if flight.velocity == 0 {
            return self.stationary_step(guid, flight, &row);
        }
        // Count path updates, including a waypoint already under the missile.
        if flight.path.as_ref().is_none_or(|(points, index)| *index < points.len()) {
            crate::path::apply_acceleration(
                &mut flight.velocity, flight.max_velocity, &mut flight.acceleration, &mut flight.acceleration_counter,
            );
        }
        let start = flight.fixed;
        let before = cell(start);
        let collide = missile_fns::collide_mask(&row);
        let resident = flight.room;
        let nearby = |ctx: &Self, x, y| {
            if ctx.st.map_rooms {
                ctx.nearby_missile_room(resident?, (x, y))
            } else {
                ctx.st.map.find_better_nearby_room(resident, x, y)
            }
        };
        // The marker is a shared bit. Leaving even an intermediate cell clears it.
        let mut marked = before;
        let mask_at = |x, y| {
            nearby(self, x, y)?;
            if !row.collision {
                // Even without a marker, the full width must clear the step before any unit is hit.
                return Some(self.st.map.block_all_width(resident, x, y, row.size, collide));
            }
            let mask = self.st.map.remove_get_width(
                resident, [marked.0, marked.1], [x, y], row.size, COLLIDE_MISSILE, collide,
            );
            if mask & 5 == 0 {
                marked = (x, y);
            }
            Some(mask)
        };
        // Decelerating to a stop ends the path just like reaching the last waypoint.
        let (motion, path_ended) = if flight.velocity == 0 {
            (Motion::Clear, true)
        } else if flight.path.is_some() {
            skill_pal::path_step(mask_at, &mut flight)
        } else {
            (trace(mask_at, &mut flight.fixed, &mut flight.saved, flight.direction, flight.velocity), false)
        };
        // An endpoint needs a reachable grid even when the path stays linked to
        // its launch room. A fast step can run past the last saved collision cell.
        let endpoint = cell(flight.fixed);
        let room = nearby(self, endpoint.0, endpoint.1);
        let motion = if room.is_none() {
            flight.fixed = start;
            Motion::RoomBoundary
        } else {
            motion
        };
        let here = cell(flight.fixed);
        flight.moved = here != before;
        if flight.check_room && let Some(room) = room && Some(room) != resident {
            self.transfer_missile(guid, &mut flight, room);
        }
        if path_ended && motion == Motion::Clear {
            if miasma {
                return self.finish_miasma_chain(guid, flight, &row);
            }
            self.st.combat.flights.insert(guid, flight);
            self.hits(guid, None, true);
            return self.retire(guid, here, Retire::Expired);
        }
        match motion {
            Motion::Wall => {
                self.st.combat.flights.insert(guid, flight);
                self.hits(guid, None, true);
                return self.retire(guid, here, Retire::Wall);
            }
            Motion::RoomBoundary => {
                // The position rolls back, but a partial step may have marked another cell.
                if row.collision && marked != here {
                    self.st.map.remove_width(resident, marked.0, marked.1, row.size, COLLIDE_MISSILE);
                }
                self.st.combat.flights.insert(guid, flight);
                self.hits(guid, None, true);
                return self.retire(guid, here, Retire::RoomBoundary);
            }
            Motion::Clear => {}
        }
        flight.remaining -= 1;
        if flight.remaining <= 0 {
            self.st.combat.flights.insert(guid, flight);
            // A forced hit can keep the missile alive for retargeting, as with Guided Arrow.
            if self.hits(guid, None, true).0 != 2 && self.st.combat.flights.contains_key(&guid) {
                return;
            }
            return self.retire(guid, here, Retire::Expired);
        }
        let Some(room) = flight.room else {
            self.st.combat.flights.remove(&guid);
            return self.retire(guid, here, Retire::RoomBoundary);
        };
        if flight.remaining > flight.activation {
            self.st.combat.flights.insert(guid, flight);
            return;
        }
        let saved = flight.saved.clone();
        self.st.combat.flights.insert(guid, flight);
        for (x, y) in saved {
            let mask = self.st.map.block_all_width(Some(room), x, y, row.size, collide);
            if mask == 0 {
                continue;
            }
            if let Some(target) = self.missile_candidate(guid, &row, (x, y)) {
                let (result, landed) = self.hits(guid, Some(target), false);
                if result == 2 {
                    return self.retire(guid, (x, y), Retire::Hit { target, landed });
                }
                // A surviving missile resumes on its next frame, even when this step crossed
                // more cells after the first contact.
                return;
            }
            if mask & 4 != 0 {
                self.hits(guid, None, true);
                return self.retire(guid, (x, y), Retire::Wall);
            }
        }
    }

    /// After a cell change, spawn a stationary poison trail missile before the next step. Inherit
    /// skill and level. Positive SrvCalc1 enables looping with a multiplier of `2 * level - 2`. New
    /// missiles have no prior cell change.
    fn poison_trail(&mut self, guid: u32, flight: &Flight, row: &MissileRow) {
        if row.sub_missile[0] < 0 || !flight.moved {
            return;
        }
        let mut mseed = flight.seed.clone();
        let calc = self.eval_missile_calc(flight.owner, Some(&mut mseed), row.srv_calc1, row, flight.level);
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.seed = mseed;
        }
        let at = cell(flight.fixed);
        let args = MissileArgs {
            id: row.sub_missile[0] as usize,
            skill: flight.skill,
            level: flight.level,
            origin: Some(at),
            aim: at,
            activate: None,
            flag2: false,
            quantity: -1,
            velocity: Some(0),
            frames: None,
            sub_loop: (calc > 0).then_some(flight.level * 2 - 2),
        };
        self.creating_missile(flight.owner, &args);
    }

    /// Stationary missiles update their frame count before testing the spawn cell with mask 0x7FFF.
    /// A wall or player block removes them without a hit. Active missiles test the saved cell for
    /// collisions.
    fn stationary_step(&mut self, guid: u32, mut flight: Flight, row: &MissileRow) {
        let here = cell(flight.fixed);
        flight.remaining -= 1;
        if flight.remaining <= 0 {
            self.st.combat.flights.insert(guid, flight);
            self.hits(guid, None, true);
            return self.retire(guid, here, Retire::Expired);
        }
        // Blizzard and Fissure controllers and quest effects can outlive a newly blocked center.
        // Native area missiles handle units at the center in their pulse.
        if (matches!(row.srv_do_func, 8 | 10 | 17 | 18 | 25 | 36) && row.collide_type == 0)
            || self.native_area_missile(flight.missile, flight.skill, row.srv_do_func)
            || (self.st.rules.native_d2r && skill_fire::apocalypse_timer(&flight, row))
        {
            self.st.combat.flights.insert(guid, flight);
            return;
        }
        let room = flight.room;
        let collide = self.st.map.block_all_width(room, here.0, here.1, row.size, 0x7FFF);
        if collide & 5 != 0 {
            return self.retire(guid, here, Retire::Wall);
        }
        let active = flight.remaining <= flight.activation;
        self.st.combat.flights.insert(guid, flight);
        if !active || collide == 0 {
            return;
        }
        let mask = self.st.map.block_all_width(room, here.0, here.1, row.size, missile_fns::collide_mask(&row));
        if mask == 0 {
            return;
        }
        if let Some(target) = self.missile_candidate(guid, row, here) {
            let (result, landed) = self.hits(guid, Some(target), false);
            if result == 2 {
                self.retire(guid, here, Retire::Hit { target, landed });
            }
            return;
        }
        if mask & 4 != 0 {
            self.hits(guid, None, true);
            self.retire(guid, here, Retire::Wall);
        }
    }

    /// The mask opens a scan of the missile's adjacent rooms. A rejected overlap
    /// leaves the last contact untouched and allows another unit at the same cell.
    fn missile_candidate(&mut self, guid: u32, row: &MissileRow, at: (i32, i32)) -> Option<UnitId> {
        const REQUIRED: u32 = skill_nec::UNITFLAG_CANBEATTACKED | skill_nec::UNITFLAG_ISVALIDTARGET;
        let flight = self.st.combat.flights.get(&guid)?;
        let room = flight.room? as u32;
        let shared_grid = !self.st.map_rooms && self.st.map.rooms.len() == 1;
        let rooms = self.effect_rooms(if shared_grid { flight.standalone_room } else { room });
        let owner = missile_owner(self.st, flight.owner).map(|u| u.id);
        // Unit slots survive relinks. Order just the overlapping units by room,
        // then newest link first, independently of allocation order.
        let mut overlaps = Vec::new();
        for unit in &self.st.units {
            let Some(link) = unit.room else { continue };
            // Even the largest pair of footprints reaches only two cells per axis.
            if at.0.abs_diff(unit.pos.0) > 2 || at.1.abs_diff(unit.pos.1) > 2 {
                continue;
            }
            let Some(index) = rooms.iter().position(|&r| r == link) else { continue };
            if registered_actor(self.st, unit.id).is_none() || !self.targetable(unit)
                || !collision_overlaps(at, unit.pos, size_x(self.st, unit), row.size)
                || flight.repeats_contact(row, unit.id)
                || row.next_hit && self.next_hit_blocked(flight, unit)
            {
                continue;
            }
            overlaps.push((index, std::cmp::Reverse(unit.room_link), unit.id));
        }
        overlaps.sort_unstable();
        for (_, _, id) in overlaps {
            let kind = self.u(id).kind;
            let accepts = match row.collide_type {
                1 => kind == UNIT_PLAYER || crate::monster::ai::AiHost::alignment(self, id) == 2,
                2 | 5 => kind == UNIT_MONSTER,
                3 | 8 => true,
                _ => false,
            };
            if accepts && self.unit_flags_of(id) & REQUIRED == REQUIRED
                && (row.collide_friend || owner.is_none_or(|owner| HitHost::can_attack(self, owner, id)))
            {
                return Some(id);
            }
        }
        None
    }

    /// A dying or dead unit is no longer selectable, regardless of its flags.
    fn targetable(&self, unit: &Unit) -> bool {
        if unit.kind == UNIT_MONSTER {
            !unit.dead()
        } else {
            !matches!(unit.mode, pmode::DEATH | pmode::DEAD)
        }
    }

    /// Result 1 keeps the missile and 2 removes it. Remaining pierces extend flight. A hit handler
    /// can override the removal flags.
    fn hits(&mut self, guid: u32, target: Option<UnitId>, force: bool) -> (i32, bool) {
        let Some(mut flight) = self.st.combat.flights.get(&guid).cloned() else { return (2, false) };
        let Some(row) = self.missile_row(flight.missile) else { return (2, false) };
        let owner = flight.owner;
        let registered = missile_owner(self.st, owner).is_some();
        let mut kill_flags: u32 = if row.flags & 0x02 != 0 { 0 } else { 2 };
        let mut hit_result = 3;
        let mut landed = false;
        if let Some(t) = target {
            if row.next_hit && self.next_hit_blocked(&flight, self.u(t)) {
                return (1, false);
            }
            if flight.repeats_contact(&row, t) {
                return (1, false);
            }
            flight.last_contact = Some(t);
            self.st.combat.flights.insert(guid, flight.clone());
            // Mode 1 can select an alignment-2 monster, but only players take its hit.
            if (row.collide_type == 1 && self.u(t).kind != UNIT_PLAYER)
                || (row.collide_type == 2 && self.u(t).kind != UNIT_MONSTER)
            {
                return (1, false);
            }
            // Ownerless missiles still collide, but cannot draw on the former owner's stats.
            if registered && !HitHost::can_attack(self, owner, t) && !row.collide_friend {
                return (1, false);
            }
            if flight.record_echo_contact(t) {
                self.st.combat.flights.insert(guid, flight.clone());
            }
            if registered && row.flags & 0x04 != 0
                && (self.u(owner).stat(cstat::SKILL_PIERCE) != 0 || self.u(owner).stat(cstat::ITEM_PIERCE) != 0)
            {
                // Spend one remaining pierce and continue flight.
                let left = flight.stat(cstat::PIERCE_IDX);
                if left != 0 {
                    hit_result = 2;
                    flight.stats.insert(cstat::PIERCE_IDX, left - 1);
                    self.st.combat.flights.insert(guid, flight.clone());
                }
            }
        }
        if row.collide_kill {
            kill_flags |= 1;
        }
        let mut skip_hit = false;
        if let Some(t) = target {
            if row.to_hit && (!registered || !hit::roll_attack_hit(self, owner, t, flight.tohit, true)) {
                self.mark_missile_hit(&flight, &row, Some(t));
                // Dispatch event 0 to the target after a miss.
                self.dispatch_sorc_events(0, t, skill_sor::Other::Missile(guid), None);
                if !row.always_explode || row.srv_hit_func <= 0 {
                    return (2, false);
                }
                return match self.missile_hit_function(guid, Some(t)) {
                    Some(r) if r & 4 != 0 || flight.separate_contacts() => (1, false),
                    Some(_) => (2, false),
                    None => {
                        self.unported(owner, "Missile server hit function");
                        (2, false)
                    }
                };
            }
            landed = true;
        } else if !force && !row.always_explode {
            skip_hit = true;
        }
        if !skip_hit {
            if hit_result & 2 != 0 {
                self.mark_missile_hit(&flight, &row, target);
            }
            if hit_result & 2 != 0
                && let Some(t) = target
            {
                // Dispatch event 0 to the target before the hit handler.
                self.dispatch_sorc_events(0, t, skill_sor::Other::Missile(guid), None);
            }
            if hit_result & 2 != 0 && row.srv_hit_func > 0 {
                match self.missile_hit_function(guid, target) {
                    Some(r) => {
                        kill_flags = r;
                        if r & 4 != 0 {
                            return (1, landed);
                        }
                    }
                    None => self.unported(owner, "Missile server hit function"),
                }
                match self.st.combat.flights.get(&guid) {
                    Some(f) => flight = f.clone(),
                    None => return (2, landed),
                }
            }
            if kill_flags & 2 != 0
                && let Some(t) = target
            {
                // A delayed Summit hit may arrive in the middle of a different attack.
                // Damage callbacks see the missile's skill without reselecting the aura.
                let auxiliary = self.st.rules.native_d2r && row.native
                    && matches!(flight.skill, 406 | 412 | 413 | 414)
                    && missile_owner(self.st, owner).is_some_and(|u| u.kind == UNIT_MONSTER);
                let previous = auxiliary.then(|| self.st.combat.current_skill.insert(owner, flight.skill));
                let mut damage = self.missile_set_damage(&mut flight, Some(t));
                if row.srv_dmg_func > 0 {
                    self.missile_damage_function(&mut flight, &row, t, &mut damage);
                }
                if self.hit_with_armor_reduction(owner, t, &mut damage, &row, &mut flight) {
                    let frame = self.now();
                    self.log(Event::Hit {
                        frame,
                        attacker: owner,
                        victim: t,
                        result: damage.result_flags,
                        damage: damage.dmg_total,
                        hit_class: damage.hit_class,
                    });
                }
                // A callback that ended or replaced the attack owns that change.
                if let Some(saved) = previous && self.st.combat.current_skill.get(&owner) == Some(&flight.skill) {
                    if let Some(skill) = saved {
                        self.st.combat.current_skill.insert(owner, skill);
                    } else {
                        self.st.combat.current_skill.remove(&owner);
                    }
                }
                if self.st.combat.flights.contains_key(&guid) {
                    self.st.combat.flights.insert(guid, flight);
                }
            }
        }
        if (kill_flags & 1 != 0 || force) && hit_result & 1 != 0 {
            // Forced hits and killing contacts clear the width even for a shared marker.
            if let Some(f) = self.st.combat.flights.get(&guid) {
                let (room, at) = (f.room, cell(f.fixed));
                if room.is_some() {
                    self.st.map.remove_width(room, at.0, at.1, row.size, COLLIDE_MISSILE);
                }
            }
            return (2, landed);
        }
        (1, landed)
    }

    fn next_hit_blocked(&self, flight: &Flight, target: &Unit) -> bool {
        if self.st.rules.native_d2r && flight.uses_native_next_hit() {
            return self.native_hit_pending(flight.skill, target.id);
        }
        flight.recent_contact(target)
    }

    fn native_hit_pending(&self, skill: i32, target: UnitId) -> bool {
        self.st.combat.native_next_hit.get(&(skill, target))
            .is_some_and(|until| (until.wrapping_sub(self.now()) as i32) > 0)
    }

    fn mark_native_hit(&mut self, skill: i32, target: UnitId, delay: i32) -> bool {
        if self.native_hit_pending(skill, target) {
            return false;
        }
        let expiry = self.now().wrapping_add(delay as u32);
        self.st.combat.native_next_hit.insert((skill, target), expiry);
        true
    }

    fn mark_missile_hit(&mut self, flight: &Flight, row: &MissileRow, target: Option<UnitId>) {
        if self.st.rules.native_d2r && flight.uses_native_next_hit() {
            // Ring's area handler marks every eligible victim, including the direct contact.
            if row.next_hit && flight.skill != skill_fire::RING && let Some(t) = target {
                self.mark_native_hit(flight.skill, t, row.next_delay);
            }
            return;
        }
        if !flight.separate_contacts() {
            self.apply_next_hit_state(row, target);
        }
    }

    /// Classic NextHit uses a flag-2 list and expiry event 12.
    fn apply_next_hit_state(&mut self, row: &MissileRow, target: Option<UnitId>) {
        let Some(t) = target else { return };
        if !row.next_hit {
            return;
        }
        let expiry = self.now() as i32 + row.next_delay;
        let (kind, guid) = (self.u(t).kind, self.u(t).guid);
        let mut list = StatList::new(2, expiry, kind, guid);
        list.state = STATE_JUSTHIT;
        list.expire = Expire::ClearState;
        self.set_event_kind(t, EVENT_REMOVE_STATE, expiry as u32, 0, 0);
        self.um(t).states.attach(list);
        self.set_state(t, STATE_JUSTHIT, true);
    }

    /// Roll physical and elemental damage on the missile seed. Apply the target bonus with a -90
    /// floor, deadly strike and bypass flags.
    pub(super) fn missile_set_damage(&mut self, flight: &mut Flight, target: Option<UnitId>) -> Damage {
        let mut damage = Damage::default();
        let (mut min, mut max) = (flight.stat(cstat::MINDAMAGE), flight.stat(cstat::MAXDAMAGE));
        let mut phys = 0;
        if max > 0 && min > 0 {
            if min > max {
                std::mem::swap(&mut min, &mut max);
            }
            phys = flight.seed.draw_below(max - min) as i32 + min;
        }
        let roll = |flight: &mut Flight, lo: u32, hi: u32, mastery: u32| {
            let (lo, hi) = (flight.stat(lo), flight.stat(hi));
            let m = flight.stat(mastery);
            roll_elemental_mastery(&mut flight.seed, lo, hi, m)
        };
        for (lo, hi, m, field) in [
            (cstat::FIREMINDAM, cstat::FIREMAXDAM, cstat::PASSIVE_FIRE_MASTERY, 0),
            (cstat::MAGICMINDAM, cstat::MAGICMAXDAM, cstat::PASSIVE_MAG_MASTERY, 1),
            (cstat::LIGHTMINDAM, cstat::LIGHTMAXDAM, cstat::PASSIVE_LTNG_MASTERY, 2),
            (cstat::COLDMINDAM, cstat::COLDMAXDAM, cstat::PASSIVE_COLD_MASTERY, 3),
        ] {
            let value = roll(flight, lo, hi, m);
            match field {
                0 => damage.fire = value,
                1 => damage.mag = value,
                2 => damage.ltng = value,
                _ => damage.cold = value,
            }
        }
        damage.cold_len = flight.stat(cstat::COLDLENGTH);
        damage.pois = roll(flight, cstat::POISONMINDAM, cstat::POISONMAXDAM, cstat::PASSIVE_POIS_MASTERY);
        let count = flight.stat(cstat::POISON_COUNT);
        damage.pois_len = flight.stat(cstat::POISONLENGTH);
        if count > 1 {
            damage.pois_len /= count;
        }
        damage.mana_leech = flight.stat(cstat::MANADRAINMINDAM);
        damage.life_leech = flight.stat(cstat::LIFEDRAINMINDAM);
        damage.stam_leech = flight.stat(cstat::STAMDRAINMINDAM);
        damage.burn = roll(flight, cstat::BURNINGMIN, cstat::BURNINGMAX, cstat::PASSIVE_FIRE_MASTERY);
        damage.burn_len = flight.stat(cstat::FIRELENGTH);
        damage.stun_len = flight.stat(cstat::STUNLENGTH);
        let mut pct = flight.stat(cstat::DAMAGEPERCENT);
        if let Some(target) = target {
            if HitHost::is_demon(self, target) {
                pct += flight.stat(cstat::ITEM_DEMONDAMAGE_PERCENT);
            }
            if HitHost::is_undead(self, target) {
                pct += flight.stat(cstat::ITEM_UNDEADDAMAGE_PERCENT);
            }
            // The missile's damage percent against monster types its target counts as.
            if let Some(mon_type) = self.monster_mon_type(target).filter(|&t| t > 0) {
                let against = flight.stats.iter().filter(|&(&k, &v)| k & 0xFFFF == cstat::DAMAGE_VS_MONTYPE && v != 0).take(0x80);
                for (&k, &value) in against {
                    if self.mon_type_counts_as(i32::from((k >> 16) as u16), mon_type) {
                        pct += value;
                    }
                }
            }
        }
        let pct = pct.max(-90);
        phys = phys.wrapping_mul(pct) / 100 + phys;
        if flight.stat(cstat::DEADLYSTRIKE) != 0 {
            phys = phys.wrapping_mul(2);
            damage.result_flags |= 0x2000;
        }
        for (id, flag) in [(cstat::SKILL_BYPASS_UNDEAD, 0x100), (cstat::SKILL_BYPASS_DEMONS, 0x200), (cstat::SKILL_BYPASS_BEASTS, 0x400)] {
            if flight.stat(id) != 0 {
                damage.hit_flags |= flag;
            }
        }
        damage.phys = phys;
        damage
    }

    /// Armor reduction comes from the missile even when the owner is gone.
    fn hit_with_armor_reduction(&mut self, owner: UnitId, target: UnitId, damage: &mut Damage, row: &MissileRow, flight: &mut Flight) -> bool {
        let resolved = self.apply_missile_hit_damage(owner, target, damage, row, flight);
        let reduction = flight.stat(cstat::ITEM_DAMAGETARGETAC);
        if reduction != 0 && self.u(target).kind == UNIT_MONSTER && !self.is_hireling(target) {
            let ac = (self.u(target).stat(stat::ARMORCLASS) + reduction).max(0);
            self.um(target).set(stat::ARMORCLASS, ac);
        }
        resolved
    }

    /// Recheck registration after the hit callbacks, before changing flags or rolling defenses.
    fn apply_missile_hit_damage(&mut self, owner: UnitId, target: UnitId, damage: &mut Damage, row: &MissileRow, flight: &mut Flight) -> bool {
        if missile_owner(self.st, owner).is_none() {
            return false;
        }
        damage.result_flags |= 1;
        if !self.u(target).state(STATE_UNINTERRUPTABLE) {
            if row.flags & 0x40 != 0 {
                damage.result_flags |= 4;
            } else if row.flags & 0x80 != 0 {
                damage.result_flags |= 0x4000;
            }
            if row.knockback > 0 && (flight.seed.draw_below(100) as i32) < row.knockback {
                damage.result_flags |= 8;
            }
        }
        let expansion = i32::from(self.st.rules.expansion);
        let mut flags = hit::check_block_and_evasion(self, owner, target, true, damage.phys != 0, expansion);
        if flags & 0x1F != 0 && row.flags & 0x40 == 0 && row.knockback == 0 {
            damage.result_flags = (damage.result_flags & 0xFFFE) | 0x4000;
            flags &= !31;
        }
        if flags & 8 != 0 {
            damage.result_flags |= 0x200;
        }
        if flags & 2 != 0 {
            damage.result_flags |= 0x100;
        }
        if flags & 0x11 != 0 {
            damage.result_flags |= 0x10;
        }
        if flags != 0 {
            damage.result_flags &= 0xFFFE;
        }
        damage.hit_class = row.hit_class | (damage.hit_class & 0xF0);
        // The monster owner rolls even when a block or evasion prevented damage.
        damage::apply_damage_critical(self, owner, target, damage);
        // Missile unit flag 1 (weapon damage) and flag 2.
        if flight.unit_flags & 1 != 0 {
            damage.hit_flags |= 0x20;
        }
        if flight.unit_flags & 2 != 0 {
            damage.hit_flags |= 0x80;
        }
        damage.pierce_pct = flight.stat(cstat::DAMAGE_FRAMERATE);
        if damage.result_flags & 1 != 0 {
            if self.st.rules.native_d2r && flight.weapon_copy.is_some() {
                self.weapon_copy_hit(flight, target, damage);
            }
            self.apply_damage_to_unit(owner, target, damage, true);
        }
        self.get_hit_calculation(owner, target, damage);
        true
    }

    // ---- leech and drains ----

    /// Apply life and mana leech to the attacker.
    pub(super) fn apply_life_and_mana_leech(&mut self, defender: UnitId, attacker: UnitId, damage: &mut Damage) {
        if damage.life_leech == 0 && damage.mana_leech == 0 {
            return;
        }
        let drain = if self.u(defender).kind != UNIT_MONSTER {
            100
        } else {
            let drain = i32::from(self.st.class_rules(defender).class.drain[usize::from(self.st.rules.difficulty)]);
            if drain == 0 {
                return;
            }
            drain
        };
        damage.life_leech <<= 6;
        damage.mana_leech <<= 6;
        if self.u(attacker).kind == UNIT_PLAYER {
            let (life_div, mana_div) = self.combat_rules().map_or((0, 0), |r| r.steal_divisor);
            if life_div != 0 {
                damage.life_leech /= life_div;
            }
            if mana_div != 0 {
                damage.mana_leech /= mana_div;
            }
        } else if !self.is_hireling(attacker) && self.mon_player_form(attacker).is_none() {
            // Any attacker other than a player, hireling or player-form monster: fixed-point life
            // gain from all three drains. Hirelings and player-form monsters leech by percent of
            // physical damage without the player difficulty steal divisors.
            let mana = self.u(defender).stat(cstat::MANA);
            let stamina = self.u(defender).stat(cstat::STAMINA);
            damage.life_leech /= 64;
            damage.mana_leech /= 64;
            let life = damage.life_leech.min(damage.phys);
            let mana = damage.mana_leech.min(mana);
            let stam = damage.stam_leech.min(stamina);
            let mut amount = life + mana + stam;
            if amount == 0 {
                return;
            }
            if drain != 100 {
                amount = apply_percent(amount, drain, 100);
            }
            let cap = self.u(attacker).stat(stat::MAXHP) - self.u(attacker).stat(stat::HITPOINTS);
            amount = amount.min(cap);
            if amount <= 0 {
                return;
            }
            let hp = self.u(attacker).stat(stat::HITPOINTS);
            self.um(attacker).set(stat::HITPOINTS, hp + amount);
            self.set_unit_overlay(attacker, i32::from(OVERLAY_LIFE_LEECH));
            return;
        }
        let phys = damage.phys;
        if phys <= 0 {
            return;
        }
        let mut overlay_player = true;
        if damage.mana_leech != 0 {
            let mut amount = apply_percent(phys, damage.mana_leech, 100);
            if drain != 100 {
                amount = apply_percent(amount, drain, 100);
            }
            self.apply_mana(attacker, amount / 64);
            overlay_player = false;
        }
        let overlay = if damage.life_leech != 0 {
            let mut amount = apply_percent(phys, damage.life_leech, 100);
            if drain != 100 {
                amount = apply_percent(amount, drain, 100);
            }
            self.apply_healing(attacker, amount / 64);
            if overlay_player || self.um(attacker).seed.draw_below(2) == 0 { OVERLAY_LIFE_LEECH } else { OVERLAY_MANA_LEECH }
        } else {
            OVERLAY_MANA_LEECH
        };
        if damage.life_leech != 0 || !overlay_player {
            self.set_unit_overlay(attacker, i32::from(overlay));
        }
    }

    /// Restore life up to the unit's maximum.
    pub(super) fn apply_healing(&mut self, unit: UnitId, amount: i32) -> i32 {
        if amount <= 0 {
            return 0;
        }
        // Check both death modes and the dead flag for players and monsters.
        let mode_zero_death = summon::check_for_mode_zero_death(&*self.st, unit);
        let u = self.u(unit);
        if mode_zero_death || u.state(STATE_DEATH_DELAY) {
            return 0;
        }
        let max = u.stat(stat::MAXHP);
        let current = u.stat(stat::HITPOINTS);
        let value = if current + amount < max { current + amount } else { max };
        self.um(unit).set(stat::HITPOINTS, value);
        if value != max { amount } else { max - current }
    }

    /// Restore mana to the unit.
    fn apply_mana(&mut self, unit: UnitId, amount: i32) -> i32 {
        if amount <= 0 {
            return 0;
        }
        let max = self.u(unit).stat(cstat::MAXMANA);
        let current = self.u(unit).stat(cstat::MANA);
        let value = if current + amount < max { current + amount } else { max };
        self.um(unit).set(cstat::MANA, value);
        if value != max { amount } else { max - current }
    }

    /// Draining mana or stamina below 0x100 clears the stat.
    pub(super) fn drain(&mut self, unit: UnitId, id: u32, amount: i32) {
        if amount <= 0 {
            return;
        }
        let mut value = self.u(unit).stat(id) - amount;
        if value < 0x100 {
            value = 0;
        }
        self.um(unit).set(id, value);
    }

    // ---- player get-hit, block, death ----

    /// Resolve hit reactions for a player victim.
    pub(super) fn player_get_hit(&mut self, attacker: UnitId, victim: UnitId, damage: &Damage) {
        self.player_hit_from(HitSource::Unit(attacker), victim, damage);
    }

    pub(super) fn player_hit_from(&mut self, source: HitSource, victim: UnitId, damage: &Damage) {
        if self.combat_rules().is_none() {
            // Without class rows only the life update is modelled.
            if damage.result_flags & 6 != 0 {
                self.um(victim).upgrade_life = true;
            }
            return;
        }
        let flags = damage.result_flags;
        let frame = self.now();
        if flags & 0x80 != 0 || flags & 0x100 != 0 {
            let (stat, state) = if flags & 0x80 != 0 {
                (hit::stat::PASSIVE_DODGE, STATE_DODGE)
            } else {
                (hit::stat::PASSIVE_AVOID, STATE_AVOID)
            };
            if let HitSource::Unit(attacker) = source
                && let Some(skill_id) = self.passive_skill_for(victim, stat, state)
            {
                self.dodge_reaction(victim, attacker, skill_id);
            }
            return;
        }
        if flags & 0x200 != 0 {
            // Send sound 0x2C only to the victim when the evade skill has a positive start sound.
            if self.passive_skill_for(victim, hit::stat::PASSIVE_EVADE, STATE_EVADE).is_some_and(|s| self.skill_row(s).stsound > 0) {
                attach_player_sound(self.st, victim, EVADE_EVENT_SOUND);
            }
            return;
        }
        if flags & 0x8010 != 0 {
            if flags & 0x4000 != 0 {
                return;
            }
            let last = self.u(victim).stat(cstat::LASTBLOCKFRAME);
            let fbr = self.u(victim).stat(cstat::FASTERBLOCKRATE);
            if (frame as i32).wrapping_sub(last) <= fbr / 8 + 0xF {
                return;
            }
            // Passing the cooldown consumes the attempt even if the animation is refused.
            self.move_to_location(victim, pmode::BLOCK);
            self.um(victim).set(cstat::LASTBLOCKFRAME, frame as i32);
            return;
        }
        if flags & 2 != 0 {
            let m = self.u(victim).mode;
            if m == pmode::DEATH || m == pmode::DEAD {
                return;
            }
            self.player_death(victim, Some(source));
            return;
        }
        if flags & 8 != 0 {
            if let HitSource::Unit(attacker) = source {
                self.player_knockback(victim, attacker);
            }
            return;
        }
        if flags & 4 != 0 {
            let stunned = self.u(victim).state(STATE_STUNNED);
            if stunned || !self.should_skip_hit_recovery(victim, damage) {
                self.move_to_location(victim, pmode::GETHIT);
                return;
            }
        } else if flags & 0x4000 == 0 {
            return;
        }
        self.link_player_for_update(victim);
        self.um(victim).upgrade_life = true;
    }

    /// An accepted unit target replaces the pending action before the new mode
    /// starts. Hit recovery, block and casts at coordinates leave it queued.
    pub(super) fn cancel_interaction(&mut self, player: UnitId) {
        if let Some(client) = self.u(player).client {
            crate::item::walk::cancel(self.st, client);
        }
    }

    /// Start area movement from the host's precise position when it still describes this cell.
    fn borrow_player_path(&mut self, player: UnitId) {
        let u = self.u(player);
        if u.path.dynamic.is_some() {
            return;
        }
        let (x, y, room) = (u.pos.0 as u16, u.pos.1 as u16, self.st.map.room_at(u.pos.0, u.pos.1));
        let path = &mut self.um(player).path;
        path.combat_path_ended = false;
        let origin = path.host_path.take().filter(|p| p.subtile() == [x, y] && p.room == room);
        path.dynamic = Some(origin.unwrap_or_else(|| Box::new(DynamicPath::new_player(x, y, room, 2))));
    }

    fn begin_player_combat_path(&mut self, player: UnitId) {
        self.borrow_player_path(player);
        self.st.combat.knockback.insert(player);
    }

    /// After interruption and cancellation checks, start knockback on path 8 with distance 5 away
    /// from the attacker. Skip repeated knockback and return to idle if the path is empty.
    fn player_knockback(&mut self, victim: UnitId, attacker: UnitId) {
        if !self.try_interrupt_mode(victim, pmode::KNOCKBACK) {
            return;
        }
        self.cancel_interaction(victim);
        if self.u(victim).mode == pmode::KNOCKBACK {
            return;
        }
        self.begin_player_combat_path(victim);
        let kind = if self.u(attacker).kind == UNIT_PLAYER { UnitKind::Player } else { UnitKind::Monster };
        // The target goes on the path first: `with_dynamic_path` resolves the path's target unit
        // before it runs the closure.
        let path = self.um(victim).path.dynamic.as_mut().expect("knockback path");
        path.restore_velocity_and_path_type();
        path.set_target(Some(TargetRef { kind, id: attacker }));
        path.set_path_type(8);
        // The knockback path halves the requested distance.
        path.set_dist(5);
        let points = super::with_dynamic_path(self.st, victim, |path, env| path.calculate_path(env, false));
        self.st.combat.current_skill.remove(&victim);
        if points == 0 {
            self.set_idle_mode(victim);
            return;
        }
        // Starting knockback takes the player's place in the room update list.
        // Later animation changes in the room are sent first.
        self.link_player_for_update(victim);
        // The first vector uses the old speed. The animation sets the speed for subsequent steps.
        let frame = self.now();
        let u = self.um(victim);
        u.path.dynamic.as_mut().expect("knockback path").set_velocities(0x1000);
        u.mode = pmode::KNOCKBACK;
        u.anim = AnimState::init(AnimRecord::default_record(), 0xd5);
        u.combat_queue.clear();
        u.do_update = true;
        self.st.combat.ranged.remove(&victim);
        self.log(Event::Mode { frame, unit: victim, mode: pmode::KNOCKBACK });
        self.remove_kind(victim, EVENT_MODE_CHANGE);
        self.remove_kind(victim, EVENT_END_ANIM);
    }

    /// An approach refused during knockback can still queue a new interaction.
    /// Consume it at the end of the displacement, just as on a walk or run.
    pub(super) fn player_knockback_step(&mut self, player: UnitId) -> Option<super::WalkRequest> {
        if self.u(player).mode != pmode::KNOCKBACK || self.u(player).path.dynamic.is_none() {
            return None;
        }
        let moving = super::with_dynamic_path(self.st, player, |path, env| path.advance_unit_along_path(env, 0x400));
        self.st.ai.record_player_history(player, self.st.units[player as usize].pos);
        if moving {
            return None;
        }
        self.set_idle_mode(player);
        let client = self.u(player).client?;
        self.st.pending_interacts.remove(&client)
    }

    /// The skill behind the unit's passive state granting `stat`, per the skill table.
    fn passive_skill_for(&self, unit: UnitId, stat: u32, vanilla_state: i32) -> Option<i32> {
        match self.combat_rules().map(|r| &r.skills).filter(|s| !s.is_empty()) {
            Some(skills) => skills.iter()
                .filter(|r| r.passivestate >= 0 && r.passivestat.contains(&(stat as i32)))
                .find_map(|r| self.passive_state_skill(unit, r.passivestate)),
            None => self.passive_state_skill(unit, vanilla_state),
        }
    }

    /// The skill of the passive state `state`: the state list's `modifierlist_skill`.
    fn passive_state_skill(&self, unit: UnitId, state: i32) -> Option<i32> {
        let index = self.u(unit).states.by_state(state as u32)?;
        Some(self.u(unit).states.lists[index].base(aura::MODIFIERLIST_SKILL))
    }

    /// Dodge and Avoid set flag 4 to echo the cast to the owner. After interruption and
    /// cancellation checks, start Skill1 against the attacker. Attack rate only applies with flag
    /// byte 2 bit 3.
    fn dodge_reaction(&mut self, victim: UnitId, attacker: UnitId, skill_id: i32) {
        if !self.try_interrupt_mode(victim, pmode::SKILL1) {
            return;
        }
        self.cancel_interaction(victim);
        let record = self.st.combat.arms.get(&victim).map_or_else(AnimRecord::default_record, |a| a.skill1.clone());
        let rate = self.u(victim).stat(stat::OTHER_ANIMRATE).clamp(0xF, 0xAF);
        let speed = record.speed * rate / 100;
        let frame = self.now();
        self.link_player_for_update(victim);
        let u = self.um(victim);
        u.mode = pmode::SKILL1;
        u.target = Some(attacker);
        u.anim = AnimState::init(record, speed);
        u.combat_queue.clear();
        u.do_update = true;
        self.st.combat.current_skill.insert(victim, skill_id);
        self.st.combat.cast_to_owner.insert(victim);
        self.st.combat.ranged.insert(victim);
        self.st.combat.do_done.remove(&victim);
        self.log(Event::Mode { frame, unit: victim, mode: pmode::SKILL1 });
        self.remove_kind(victim, EVENT_MODE_CHANGE);
        self.remove_kind(victim, EVENT_END_ANIM);
        self.setup_anim_events(victim, 0);
    }

    /// Compare the unsigned frame to the animation end plus five. A missing timer reads zero.
    fn near_end(&self, player: UnitId) -> bool {
        let end = self.timers.pending(TimerFamily::Player, player, EVENT_END_ANIM);
        self.now() <= (end as u32).wrapping_add(5)
    }

    /// Try to cancel the current mode for movement or an ordinary attack.
    fn try_cancel(&mut self, player: UnitId, new: u32) -> bool {
        let u = self.u(player);
        if u.state(STATE_UNINTERRUPTABLE) || matches!(u.mode, pmode::DEATH | pmode::DEAD) {
            return false;
        }
        if new == pmode::DEATH {
            return true;
        }
        let Some(current) = self.st.combat.current_skill.get(&player).copied() else { return true };
        let Some(row) = self.combat_rules().and_then(|r| r.skills.get(current as usize)).copied() else { return true };
        // skills.txt `interrupt` (flag byte 3, bit 7): cancelable unless concentrating.
        if (row.flags >> 24) & 0x80 != 0 {
            let concentrate = self.concentrating(player);
            if self.u(player).state(STATE_CONCENTRATION) {
                // Only the aura's own layer-zero percentage protects the current action.
                let states = &self.u(player).states;
                let pct = states.by_state(STATE_CONCENTRATION)
                    .map_or(0, |index| aura::list_stat(&states.lists[index], cstat::SKILL_CONCENTRATION));
                let roll = self.um(player).seed.draw_below(100) as i32;
                if roll >= pct && !concentrate {
                    return true;
                }
            } else if !concentrate {
                return true;
            }
            return self.u(player).mode == pmode::NEUTRAL;
        }
        if self.u(player).mode == pmode::NEUTRAL {
            return true;
        }
        match new {
            7 | 8 | 10 | 11 | 13 | 0x12 => self.near_end(player),
            _ => false,
        }
    }

    /// Whether a strike's own aura state (start function 32) protects the action.
    fn concentrating(&self, unit: UnitId) -> bool {
        let u = self.u(unit);
        match self.combat_rules().map(|r| &r.skills).filter(|s| !s.is_empty()) {
            Some(skills) => skills.iter().any(|r| r.srvstfunc == 32 && r.aurastate >= 0 && u.state(r.aurastate as u32)),
            None => u.state(STATE_CONCENTRATE),
        }
    }

    /// Check the cursor and animation before cancellation can roll for concentration.
    fn try_interrupt_mode(&mut self, player: UnitId, new: u32) -> bool {
        let u = self.u(player);
        if !matches!(new, pmode::DEATH | pmode::DEAD) && u.client.is_some_and(|client| self.st.has_cursor_item(client)) {
            return false;
        }
        let current_skill = self.st.combat.current_skill.get(&player).copied();
        let seqinput = current_skill.is_some_and(|s| self.skill_row(s).seqinput > 0);
        can_interrupt(new, u.mode, u.class, self.near_end(player), seqinput) && self.try_cancel(player, new)
    }

    /// Check cancellation before a repeated Attack, cast or new sequence replaces
    /// the target and animation timers.
    pub(super) fn can_start_skill_command(&mut self, player: UnitId, skill_id: i32) -> bool {
        let mode = self.u(player).mode;
        if mode == pmode::ATTACK1 {
            return skill_id == skill::ATTACK && self.try_interrupt_mode(player, pmode::ATTACK1);
        }
        if matches!(mode, pmode::CAST | pmode::SEQUENCE | pmode::KNOCKBACK) {
            let next = self.skill_row(skill_id).anim as u32;
            // In classic play a second cast goes through cancellation even
            // when the same skill and aim are requested before its marker.
            let repeat_cast = mode == pmode::CAST && next == pmode::CAST;
            if matches!(next, pmode::CAST | pmode::SEQUENCE) && !(repeat_cast && self.st.rules.native_d2r) {
                return self.try_interrupt_mode(player, next);
            }
        }
        self.combat_rules().is_none() || matches!(mode, pmode::NEUTRAL | pmode::TOWN_NEUTRAL | pmode::WALK | pmode::RUN | pmode::TOWN_WALK)
    }

    /// GetHit, Block and Death must pass interruption checks before changing mode.
    fn move_to_location(&mut self, player: UnitId, new: u32) -> bool {
        if !self.try_interrupt_mode(player, new) {
            return false;
        }
        self.start_player_mode(player, new);
        true
    }

    /// Before walking or running from a combat mode, check interruption and cancellation. Attacks,
    /// casts and throws can yield through five frames after animation end. On success clear the
    /// skill, combat state and animation timers.
    pub(super) fn player_move_gate(&mut self, player: UnitId, new: u32) -> bool {
        if !self.try_interrupt_mode(player, new) {
            return false;
        }
        self.remove_kind(player, EVENT_MODE_CHANGE);
        self.remove_kind(player, EVENT_END_ANIM);
        let u = self.um(player);
        u.target = None;
        u.combat_queue.clear();
        u.anim.seq = None;
        // The new path's owner queues the movement update. The old area path must stay silent.
        u.do_update = false;
        self.st.combat.current_skill.remove(&player);
        self.st.combat.ranged.remove(&player);
        self.st.combat.skill_params.remove(&player);
        self.st.combat.cast_to_owner.remove(&player);
        if self.st.combat.knockback.remove(&player) {
            self.um(player).path.dynamic = None;
            self.st.combat.knockback_ended.insert(player);
        }
        true
    }

    /// Return to idle if path creation failed after [`Self::player_move_gate`] ended the previous
    /// mode.
    pub(super) fn player_set_idle(&mut self, player: UnitId) {
        self.set_idle_mode(player);
    }

    /// The combat modes' move functions: the class's record at the mode speed (GetHit and
    /// Block at `0x32 + diminished(FHR/FBR)` percent), the player anim events, the mode message.
    fn start_player_mode(&mut self, player: UnitId, new: u32) {
        let class = self.u(player).class;
        let (record, rate) = match new {
            pmode::GETHIT => (self.class_record(|r| &r.gethit, class), 0x32 + anim::diminished(1, self.u(player).stat(cstat::FASTERGETHITRATE))),
            pmode::BLOCK => (self.class_record(|r| &r.block, class), 0x32 + anim::diminished(3, self.u(player).stat(cstat::FASTERBLOCKRATE))),
            pmode::DEATH => (self.class_record(|r| &r.death, class), 100),
            _ => (AnimRecord::default_record(), 100),
        };
        let speed = record.speed * rate / 100;
        let frame = self.now();
        // Reserve the reaction's place among other room updates before marking the mode dirty.
        self.link_player_for_update(player);
        let u = self.um(player);
        u.mode = new;
        u.anim = AnimState::init(record, speed);
        u.combat_queue.clear();
        u.do_update = true;
        if new == pmode::DEATH {
            u.target = None;
        }
        self.st.combat.ranged.remove(&player);
        self.log(Event::Mode { frame, unit: player, mode: new });
        self.remove_kind(player, EVENT_MODE_CHANGE);
        self.remove_kind(player, EVENT_END_ANIM);
        self.setup_anim_events(player, 0);
    }

    /// Only players and monsters can earn arena credit or count as a player kill.
    fn player_death(&mut self, victim: UnitId, killer: Option<HitSource>) {
        if !self.move_to_location(victim, pmode::DEATH) {
            return;
        }
        self.cancel_interaction(victim);
        let unit = match killer {
            Some(HitSource::Unit(id)) => Some(id),
            _ => None,
        };
        self.handle_death_penalties(victim, unit);
        self.clear_player_death_effects(victim);
        self.set_player_death_collision(victim);
        if let Some(attacker) = killer {
            self.announce_player_death(victim, attacker);
        }
        super::quest_hooks::on_player_death(self.st, victim);
    }

    fn announce_player_death(&mut self, victim: UnitId, attacker: HitSource) {
        let (class, kind, killer_name) = match attacker {
            HitSource::Object(class) => (class, skill_sor::UNIT_OBJECT, Vec::new()),
            HitSource::Unit(attacker) => {
                if self.is_pvp_death(victim, attacker) {
                    self.drop_ear_on_pvp_death(victim);
                }
                self.st.combat.death.arena_kills.push((attacker, victim));
                let killer = self.slain_by(attacker);
                let k = self.u(killer);
                let name = if k.kind == UNIT_PLAYER { self.st.combat.names.get(&killer).cloned().unwrap_or_default() } else { Vec::new() };
                (k.class_id, k.kind as u8, name)
            }
        };
        let victim_name = self.st.combat.names.get(&victim).cloned().unwrap_or_default();
        let packet = death_message(class, kind, &victim_name, &killer_name);
        let clients: Vec<usize> = self.st.units.iter().filter_map(|u| u.client).collect();
        for client in clients {
            self.st.combat.direct.push((client, packet.clone()));
        }
    }

    /// Apply the gold penalty first, then experience loss unless the kill counts as player-caused.
    fn handle_death_penalties(&mut self, victim: UnitId, killer: Option<UnitId>) {
        let frame = self.now();
        // Gold treats another player or a player-owned monster as a player killer. Experience also
        // exempts self-kills.
        let player_side = |k: UnitId| self.u(self.slain_by(k)).kind == UNIT_PLAYER;
        let by_player = killer.is_some_and(|k| k != victim && player_side(k));
        let exp_spared = killer.is_some_and(player_side);
        let gold_lost = self.apply_gold_penalty_on_death(victim, by_player);
        let mut lost = 0;
        if !exp_spared {
            lost = self.apply_death_exp_penalty(victim);
        }
        self.st.combat.events.push(MissileEvent::DeathPenalty { frame, unit: victim, experience: lost, gold: gold_lost });
    }

    /// Lose `min(level, 20)` percent of carried and stashed gold. Single player protects `level *
    /// 500` and caps losses at carried gold. Multiplayer can draw the excess from the stash. Player
    /// kills drop the penalty, other deaths drop the remaining carried gold.
    fn apply_gold_penalty_on_death(&mut self, victim: UnitId, by_player: bool) -> i32 {
        let level = self.u(victim).stat(stat::LEVEL);
        let gold = self.st.combat.gold.get(&victim).copied().unwrap_or(0);
        let bank = self.u(victim).stat(cstat::GOLDBANK);
        let total = bank.wrapping_add(gold);
        let mut value = level.min(0x14).wrapping_mul(total) / 100;
        let single_player = !self.st.rules.multiplayer;
        if single_player {
            if total.wrapping_sub(value) < level.wrapping_mul(500) {
                value = total.wrapping_sub(level.wrapping_mul(500)).max(0);
            }
            value = value.min(gold);
        }
        let stash = |t: i32| if t < 0 || t > STASH_GOLD_LIMIT { 0 } else { t };
        if !by_player {
            if value <= gold {
                self.drop_gold_from_inventory(victim, gold.wrapping_sub(value));
            } else if !single_player {
                let t = stash(bank.wrapping_sub(value).wrapping_add(gold));
                self.um(victim).set(cstat::GOLDBANK, t);
            }
            self.set_carried_gold(victim, 0);
        } else {
            if value > gold {
                let t = stash(bank.wrapping_sub(value).wrapping_add(gold));
                self.um(victim).set(cstat::GOLDBANK, t);
                let carried = if value < 0 || value > level.wrapping_mul(GOLD_PER_LEVEL) { 0 } else { value };
                self.set_carried_gold(victim, carried);
            }
            self.drop_gold_from_inventory(victim, value);
        }
        let recorded = value.max(0);
        self.um(victim).set(cstat::GOLDLOST, recorded);
        recorded
    }

    /// Drop player-owned piles only within the carried balance and the `level * 10000` limit.
    /// Deduct each pile from carried gold.
    fn drop_gold_from_inventory(&mut self, unit: UnitId, amount: i32) -> bool {
        let carried = self.st.combat.gold.get(&unit).copied().unwrap_or(0);
        if !(amount <= carried && amount >= 0) {
            return false;
        }
        if amount > self.u(unit).stat(stat::LEVEL).wrapping_mul(GOLD_PER_LEVEL) {
            return false;
        }
        if amount <= 0 {
            return true;
        }
        let piles = self.spawn_gold_piles(unit, amount.min(2_000_000_000));
        for pile in piles {
            let now = self.st.combat.gold.get(&unit).copied().unwrap_or(0);
            self.set_carried_gold(unit, now.wrapping_sub(pile));
        }
        true
    }

    /// Spawn gold piles at the unit through the area's ground items.
    pub(super) fn spawn_gold_piles(&mut self, unit: UnitId, amount: i32) -> Vec<i32> {
        let Some(mut loot) = self.st.loot.take() else {
            self.unported(unit, "DropSpawnGoldPiles without the ground item tables");
            return Vec::new();
        };
        let (pos, Some(room)) = (self.u(unit).pos, self.u(unit).room) else {
            self.st.loot = Some(loot);
            return Vec::new();
        };
        let expansion = self.st.rules.expansion;
        let piles = loot.spawn_gold_piles(&mut self.st.map, pos, room, expansion, amount);
        let frame = self.now();
        for (_, what) in loot.unported.drain(..) {
            self.st.events.push(Event::Unported { frame, unit, what });
        }
        self.st.loot = Some(loot);
        piles
    }

    /// Update carried gold for the next vitals pass.
    pub(super) fn set_carried_gold(&mut self, unit: UnitId, value: i32) {
        if self.st.combat.gold.insert(unit, value) != Some(value) {
            self.st.combat.gold_changed.insert(unit);
        }
    }

    /// Lose DeathExpPenalty percent of the level span. Crossing the level floor resets experience
    /// to the level start plus one.
    fn apply_death_exp_penalty(&mut self, victim: UnitId) -> i32 {
        let level = self.u(victim).stat(stat::LEVEL);
        if level <= 1 {
            return 0;
        }
        let class = self.u(victim).class;
        let table = &self.st.rules.experience;
        let prev = table.line_level(class, level - 1);
        let range = table.line_level(class, level).wrapping_sub(prev);
        let percent = self.combat_rules().map_or(0, |r| r.death_exp_penalty);
        let mut penalty = (percent as u32).wrapping_mul(range) / 100;
        if penalty == 0 {
            return 0;
        }
        let experience = self.u(victim).stat(stat::EXPERIENCE) as u32;
        let mut new = experience.wrapping_sub(penalty);
        if new <= prev {
            penalty = (penalty as i32 + (new as i32 - prev as i32)).max(0) as u32;
            new = prev + 1;
        }
        self.st.combat.exp_loss.insert(victim, penalty as i32);
        self.um(victim).set(stat::EXPERIENCE, new as i32);
        penalty as i32
    }

    /// Attack, throw and durability skills check depletion before breaking worn weapons at
    /// animation end. Death proceeds to Dead through [`Self::handle_player_death`]. Other modes
    /// return to idle.
    pub(super) fn player_combat_end_anim(&mut self, player: UnitId) -> bool {
        if self.combat_rules().is_none() {
            return false;
        }
        let ended = self.u(player).mode;
        match ended {
            pmode::DEAD => return true,
            pmode::ATTACK1 | pmode::ATTACK2 | pmode::THROW => self.weapon_upkeep(player),
            _ => {
                if self.current_skill_wears_weapon(player) {
                    self.weapon_upkeep(player);
                }
            }
        }
        // The mode that ended decides, not the Neutral a weapon break may have set.
        if ended == pmode::DEATH {
            self.handle_player_death(player);
            return true;
        }
        self.set_idle_mode(player);
        true
    }

    /// Clear the current skill and idle in the appropriate town or field mode.
    fn set_idle_mode(&mut self, player: UnitId) {
        self.set_idle_mode_with(player, pmode::NEUTRAL);
    }

    /// Use the supplied default without a room, otherwise town idle (5) or field idle (1). Clear
    /// animation timers and the active skill.
    pub(super) fn set_idle_mode_with(&mut self, player: UnitId, default_mode: u32) {
        self.barb_idle(player);
        let pos = self.u(player).pos;
        let next = if let Some(room) = self.u(player).room {
            if self.st.map.room_in_town(Some(room as usize)) { pmode::TOWN_NEUTRAL } else { pmode::NEUTRAL }
        } else if self.st.map.room_in_town(self.st.map.room_at(pos.0, pos.1)) {
            pmode::TOWN_NEUTRAL
        } else {
            default_mode
        };
        let frame = self.now();
        if !self.st.rules.native_d2r {
            // Startup can return to idle after the action markers were scheduled.
            self.remove_kind(player, EVENT_MODE_CHANGE);
        }
        self.remove_kind(player, EVENT_END_ANIM);
        // Returning to idle takes a place in the room list even for an owner
        // who only sees a subsequent hit in this update.
        self.link_player_for_update(player);
        let u = self.um(player);
        u.mode = next;
        u.target = None;
        u.combat_queue.clear();
        u.do_update = true;
        u.anim.seq = None;
        self.st.combat.current_skill.remove(&player);
        self.st.combat.ranged.remove(&player);
        self.st.combat.skill_params.remove(&player);
        self.st.combat.cast_to_owner.remove(&player);
        if self.st.combat.knockback.remove(&player) {
            let path = &mut self.um(player).path;
            if let Some(stopped) = path.dynamic.take() {
                path.host_path = Some(stopped);
                path.combat_path_ended = true;
            }
            self.st.combat.knockback_ended.insert(player);
        }
        self.log(Event::Mode { frame, unit: player, mode: next });
    }

    /// Add BlockFactor to shield block. Expansion rules scale by `(dex - 15) / (2 * max(level,
    /// 1))`. Cap at 75.
    pub(super) fn player_block_rate(&self, unit: UnitId, expansion: i32) -> i32 {
        let has_shield = if self.gear_of(unit).is_some() || self.st.combat.arms.contains_key(&unit) {
            self.pal_shield(unit).is_some()
        } else {
            self.st.combat.shields.contains(&unit)
        };
        if !has_shield {
            return 0;
        }
        let u = self.u(unit);
        let factor = self.combat_rules().and_then(|r| r.classes.get(u.class as usize)).map_or(0, |c| c.block_factor);
        block_rate(u.stat(stat::TOBLOCK), factor, u.stat(stat::DEXTERITY), u.stat(stat::LEVEL), expansion != 0)
    }

    // ---- experience ----

    /// For monster kills an experience state can credit its caster instead of the AI owner.
    /// A matching state on the victim takes precedence over one on the attacker.
    pub(super) fn kill_experience_owner(&self, attacker: UnitId, victim: UnitId) -> Option<UnitId> {
        use crate::monster::{ai::AiHost, states::flag};

        match self.u(attacker).kind {
            UNIT_PLAYER => return Some(attacker),
            UNIT_MONSTER => {}
            _ => return None,
        }
        let rules = &self.st.rules.states;
        let mut credit = None;
        for id in [attacker, victim] {
            let states = &self.u(id).states;
            if (0..rules.flags.len() as u32).any(|s| states.get(s) && rules.flag(s, flag::EXP)) {
                credit = states.by_flags(0x800).map(|i| &states.lists[i]);
            }
        }
        let owner = match credit {
            Some(list) => self.find_unit(list.owner_type, list.owner_guid)?,
            None => self.ai_owner(attacker)?,
        };
        // A timed state can outlive its caster. Departure leaves a player slot
        // behind, but the kill must not award it experience or fall back to the pet owner.
        let player = self.u(owner);
        (player.kind == UNIT_PLAYER && player.client.is_some()).then_some(owner)
    }

    /// Award the owner's hireling first, then share player experience in reverse join order.
    pub(super) fn award_kill_experience(&mut self, attacker: UnitId, victim: UnitId) {
        let mut base = self.u(victim).stat(stat::EXPERIENCE);
        if base <= 0 {
            return;
        }
        let Some(killer) = self.kill_experience_owner(attacker, victim) else { return };
        let victim_level = self.u(victim).stat(stat::LEVEL);
        if d2_mod::has_global_hooks() {
            let mut payload = crate::mod_hooks::ServerUnitKilledPayload {
                attacker_guid: self.u(attacker).guid,
                killer_guid: self.u(killer).guid,
                victim_guid: self.u(victim).guid,
                victim_class: self.u(victim).class_id,
                victim_level,
                base_experience: base,
            };
            if let Some(report) = crate::mod_hooks::dispatch_unit_killed(&mut payload) {
                if report.cancelled || payload.base_experience <= 0 {
                    return;
                }
                base = payload.base_experience;
            }
        }
        self.award_hireling_experience(killer, attacker, victim_level, base);
        let party = self.st.combat.parties.get(&killer).copied().unwrap_or(NO_PARTY);
        let level = self.u(killer).stat(stat::LEVEL);
        if party == NO_PARTY {
            let gain = self.experience_for(killer, victim_level, base, level);
            self.player_update_experience(killer, level, gain);
            return;
        }
        // Visit party members on the killer's level, newest first. Without a room only the killer
        // qualifies.
        let victim_pos = self.u(victim).pos;
        let level_of = |id: UnitId| self.u(id).room.map(|room| self.st.ai.rooms.get(&room).map(|r| r.level));
        let list = match level_of(killer) {
            None => vec![killer],
            Some(killer_level) => {
                let list = self.st.combat.party_lists.get(&party).cloned().unwrap_or_default();
                list.into_iter().filter(|&id| level_of(id) == Some(killer_level)).collect()
            }
        };
        let mut members: Vec<(UnitId, i32)> = Vec::new();
        for id in list {
            let u = self.u(id);
            if matches!(u.mode, pmode::DEATH | pmode::DEAD) {
                continue;
            }
            if victim_pos.0 == 0 || u.pos.0 == 0 {
                continue;
            }
            let dx = victim_pos.0 - u.pos.0;
            let dy = victim_pos.1 - u.pos.1;
            if ((dy * dy + dx * dx) as u32) > 0x1900 {
                continue;
            }
            if members.len() < 8 {
                members.push((id, u.stat(stat::LEVEL)));
            }
        }
        let sum: i32 = members.iter().map(|m| m.1).sum();
        if members.is_empty() || sum <= 0 {
            return;
        }
        if members.len() == 1 {
            let gain = self.experience_for(killer, victim_level, base, level);
            self.player_update_experience(killer, level, gain);
            return;
        }
        let levels: Vec<i32> = members.iter().map(|m| m.1).collect();
        for ((member, member_level), share) in members.into_iter().zip(party_shares(base, &levels)) {
            let gain = self.experience_for(member, victim_level, share, member_level);
            self.player_update_experience(member, member_level, gain);
        }
    }

    pub(super) fn experience_for(&self, player: UnitId, victim_level: i32, base: i32, level: i32) -> u32 {
        let u = self.u(player);
        let bonus = u.stat(crate::world::shrines::shrine_stat::ITEM_ADDEXPERIENCE);
        experience::experience_for_player(&self.st.rules.experience, victim_level, base, u.class, level, bonus)
    }

    /// Kills and corpse recovery trigger one event after any level change,
    /// including a downward correction against a changed experience table.
    pub(crate) fn player_update_experience(&mut self, player: UnitId, level: i32, gain: u32) {
        if self.apply_experience_and_level(player, level, gain) {
            self.dispatch_sorc_events(0xC, player, skill_sor::Other::None, None);
        }
    }

    /// Apply the award and report whether it changed the player's level.
    /// The Ancients grant levels directly without the kill event.
    pub(crate) fn apply_experience_and_level(&mut self, player: UnitId, level: i32, gain: u32) -> bool {
        let class = self.u(player).class;
        let current = self.u(player).stat(stat::EXPERIENCE) as u32;
        let update = experience::player_update_experience(&self.st.rules.experience, class, level, current, gain);
        let frame = self.now();
        let u = self.um(player);
        u.set(stat::LASTEXP, update.last as i32);
        u.set(stat::EXPERIENCE, update.experience as i32);
        self.log(Event::Experience { frame, unit: player, gain, total: update.experience, level_up: update.level_up });
        if update.level_up.is_none() {
            return false;
        }
        self.level_up(player, level);
        true
    }

    /// Reconcile the level with the current experience table.
    fn level_up(&mut self, player: UnitId, before: i32) {
        let class = self.u(player).class;
        let table = &self.st.rules.experience;
        let new_level = table.level_from_experience(class, self.u(player).stat(stat::EXPERIENCE) as u32);
        let next = table.line_level(class, new_level);
        let u = self.um(player);
        u.set(stat::LEVEL, new_level);
        u.set(cstat::NEXTEXP, next as i32);
        let delta = new_level - before;
        if delta <= 0 {
            // A save can predate an increase in the XP required for its level.
            // Report the changed base stat without requesting a level-up room update.
            if let Some(client) = u.client {
                self.st.combat.changed.push((client, vec![(stat::LEVEL as u16, new_level as u32)]));
            }
            return;
        }
        let Some(class_row) = self.combat_rules().and_then(|r| r.classes.get(class as usize)).copied() else { return };
        let u = self.u(player);
        let base_stat = |id: u32| u.base_stats().get(&id).copied().unwrap_or(0);
        let before = Vitals {
            hp: u.stat(stat::HITPOINTS),
            max_hp: base_stat(stat::MAXHP),
            mana: u.stat(cstat::MANA),
            max_mana: base_stat(cstat::MAXMANA),
            stamina: u.stat(cstat::STAMINA),
            max_stamina: base_stat(cstat::MAXSTAMINA),
            statpts: base_stat(cstat::STATPTS),
            newskills: base_stat(cstat::NEWSKILLS),
        };
        let after = level_up_vitals(before, &class_row, delta);
        let u = self.um(player);
        u.set(stat::MAXHP, after.max_hp);
        u.set(cstat::MAXMANA, after.max_mana);
        u.set(cstat::MAXSTAMINA, after.max_stamina);
        let (full_hp, full_mana, full_stamina) = (u.stat(stat::MAXHP), u.stat(cstat::MAXMANA), u.stat(cstat::MAXSTAMINA));
        u.set(stat::HITPOINTS, if before.hp > 0 { full_hp } else { before.hp });
        u.set(cstat::MANA, full_mana);
        u.set(cstat::STAMINA, full_stamina);
        u.set(cstat::STATPTS, after.statpts);
        u.set(cstat::NEWSKILLS, after.newskills);
        let guid = u.guid;
        // The level-up sound links the player before equipment and item events
        // add to the same update, and before the victim enters Death.
        self.link_player_for_update(player);
        attach_player_sound(self.st, player, LEVEL_UP_SOUND);
        let visit = self.st.combat.visits.entry(player).or_default();
        visit.refresh = true;
        visit.level = Some(new_level);
        // Send 0x75 to each player with relation flags and party status from that recipient's
        // player list.
        let party = self.st.combat.parties.get(&player).copied().unwrap_or(NO_PARTY);
        let mut recipients: Vec<&Unit> = self.st.units.iter().filter(|u| u.kind == UNIT_PLAYER && u.client.is_some()).collect();
        recipients.sort_by_key(|u| (u.guid & 0x7F, u.guid));
        let mut sends = Vec::new();
        for recipient in recipients {
            let entry = self.st.combat.player_lists.get(&recipient.id).and_then(|l| l.iter().find(|e| e.guid == guid)).copied();
            let (flags, partied) = if recipient.id == player {
                (0, 1)
            } else {
                entry.map_or((0, 0), |e| (e.relationship_flags as u16, e.is_partied))
            };
            let client = recipient.client.expect("filtered");
            sends.push((client, party_info(guid, party, new_level as u16, flags, partied)));
        }
        self.st.combat.direct.extend(sends);
        // A newly usable item can supply the callback for this very level gain.
        self.refresh_carried_equipment(player);
        // Send the owner's changed attributes in ascending stat ID order.
        let changed = [
            (cstat::STATPTS, after.statpts),
            (cstat::NEWSKILLS, after.newskills),
            (stat::MAXHP, after.max_hp),
            (cstat::MAXMANA, after.max_mana),
            (cstat::MAXSTAMINA, after.max_stamina),
            (stat::LEVEL, new_level),
        ];
        if let Some(client) = self.u(player).client {
            self.st.combat.changed.push((client, changed.map(|(s, v)| (s as u16, v as u32)).to_vec()));
        }
    }
}

#[cfg(test)]
#[path = "combat_tests.rs"]
pub(super) mod tests;

#[cfg(test)]
#[path = "summit_death_tests.rs"]
mod summit_death_tests;

#[cfg(test)]
mod player_reveal_tests {
    use super::*;
    use crate::{
        egress::{frame::{Client, PlayerListEntry, relation}, vitals::PlayerVitals},
        item::skill_select::set_skill_packet,
        monster::{live::{Area, PlayerSpec}, live_tests::fixture_rules, unit_queue::QueuedMsg},
        world::transition::{self, PlayerUnit},
    };
    use d2_gs::{d2gs_messages::ServerMessage, skill_casts::CastPacket};

    fn fixture() -> (Game, Area, Vec<PlayerUnit>) {
        let clients = (0..3).map(|i| Client {
            guid: 11 + i,
            char_name: format!("Peer{i}").into_bytes(),
            unit: Some(PlayerVitals { position: (100 + 4 * i, 100), ..PlayerVitals::default() }),
            room: Some(7 + i),
            adjacent_rooms: vec![7],
            ..Client::default()
        }).collect();
        let game = Game { clients, ..Game::default() };
        let specs = [0, 1, 2].map(|client| PlayerSpec {
            client, strength: 10, dexterity: 10, armor_class: 0, tohit: 0, tohit_factor: 0,
            seed: (1, 2), vitality: 10, energy: 10, stats: &[],
        });
        let mut area = Area::new(fixture_rules(), &game, &specs, &[]);
        area.st.combat.rules = Some(CombatRules::default());
        let mut players = vec![PlayerUnit::default(); 3];
        players[0].mode_to_others = Some(player_mode_packet(11, 7, (100, 100), 0, 0, 0));
        (game, area, players)
    }

    #[test]
    fn player_reveal_and_removal_merge_potions_with_area_states() {
        use crate::egress::{frame, vitals::{self, PotionList, StateStat}};
        use crate::monster::states::send_width;
        use d2_gs::{d2gs_messages::{FrameLen, s2c_frame_len}, unit_states::{StateMessage, StateStat as WireStat, decode_state_message}};

        let (mut game, mut area, mut players) = fixture();
        area.st.rules.states.stats[26].bits = 8;
        let rules = &area.st.rules.states;
        let decode = |packet: &[u8]| decode_state_message(packet, |stat| send_width(rules, stat)).unwrap().0;
        let vitals = game.clients[0].unit.as_mut().unwrap();
        vitals.health_pot = Some(PotionList { regen: 32, expire_frame: 5, send: StateStat { stat: 74, ..Default::default() } });
        vitals.mana_pot = Some(PotionList { regen: 48, expire_frame: 10, send: StateStat { stat: 26, send_bits: 8, ..Default::default() } });
        vitals.hpregen = 32;
        vitals.manarecovery = 48;
        let snapshot = |game: &Game, players: &mut [PlayerUnit], unit: &Unit| {
            players[0] = transition::live_player(&area.st, game, 0, unit);
            let packets = transition::player_init(game, Some(&area), players, 0, 1);
            let StateMessage::All { states, .. } = decode(packets.iter().find(|p| p[0] == 0xAA).unwrap()) else { panic!("player snapshot") };
            states
        };
        // No potion change is pending. The health and alignment lists have unsent stats.
        let mana = (106, Some(vec![WireStat { stat: 26, param: 0, value: 48 }]));
        assert_eq!(snapshot(&game, &mut players, &area.st.units[0]), [(100, Some(vec![])), (105, Some(vec![])), mana.clone()]);
        vitals::remove_expired_stat_lists(game.clients[0].unit.as_mut().unwrap(), 5);
        assert_eq!(snapshot(&game, &mut players, &area.st.units[0]), [(105, Some(vec![])), mana]);

        // One earlier state, one expired potion and the pending alignment share a single pass.
        area.st.units[0].states.set(rules, 11, true);
        for recipient in [0, 1] {
            let parts = player_parts(&area.st, &game, recipient, &area.st.units[0]);
            frame::packet_update_for_client_with(&mut game, 0, recipient, &parts);
            let bytes = game.clients[recipient].queue.chain().concat();
            let mut rest = bytes.as_slice();
            let mut changes = Vec::new();
            while !rest.is_empty() {
                let FrameLen::Complete(size) = s2c_frame_len(rest) else { panic!("incomplete player update") };
                if matches!(rest[0], 0xA7..=0xA9) {
                    changes.push(decode(&rest[..size]));
                }
                rest = &rest[size..];
            }
            assert_eq!(changes, [
                StateMessage::On { unit_type: 0, unit_id: 11, state: 11 },
                StateMessage::Off { unit_type: 0, unit_id: 11, state: 100 },
                StateMessage::Set { unit_type: 0, unit_id: 11, state: 105, stats: vec![] },
            ]);
        }
    }

    #[test]
    fn death_stop_reports_current_gold_lost_only_to_the_owner() {
        let (game, mut area, _) = fixture();
        area.st.units[0].do_update = true;
        area.st.units[0].set(stat::HITPOINTS, 0);
        area.st.units[0].mode = pmode::DEATH;
        let stop = player_mode_packet(11, 8, (100, 100), 0, 0, 0);
        for (value, attribute) in [
            (0, vec![0x1D, 0xAF, 0]),
            (254, vec![0x1D, 0xAF, 0xFE]),
            (255, vec![0x1E, 0xAF, 0xFF, 0]),
            (65_534, vec![0x1E, 0xAF, 0xFE, 0xFF]),
            (65_535, vec![0x1F, 0xAF, 0xFF, 0xFF, 0, 0]),
        ] {
            // Cross the width boundaries with the current stat distinct from its base.
            let bonus = i32::from(value > 0);
            area.st.units[0].set(cstat::GOLDLOST, value - bonus);
            area.st.units[0].set_combat(cstat::GOLDLOST, bonus);
            let unit = &area.st.units[0];
            assert_eq!(player_parts(&area.st, &game, 0, unit).mode, [stop.clone(), attribute]);
            assert_eq!(player_parts(&area.st, &game, 1, unit).mode, [stop.clone()]);
        }

        area.st.units[0].mode = pmode::DEAD;
        for recipient in [0, 1] {
            let parts = player_parts(&area.st, &game, recipient, &area.st.units[0]);
            assert_eq!(parts.mode, [player_mode_packet(11, 9, (100, 100), 0, 0, 0)]);
        }
    }

    #[test]
    fn player_reveal_sends_ongoing_cast_for_visible_and_hidden_targets() {
        let (mut game, mut area, players) = fixture();
        area.st.units[0].mode = pmode::CAST;
        area.st.units[0].target = Some(1);
        area.st.combat.current_skill.insert(0, 36);
        area.st.combat.skill_levels.entry(0).or_default().insert(36, 2);
        area.clear_update_data();
        assert!(!area.st.units[0].do_update);
        // The joiner learns about room 7 before the target's room 8.
        game.clients[2].room = None;
        let cast = |game: &Game| {
            let packets = transition::player_init(game, Some(&area), &players, 0, 2);
            let states = packets.iter().position(|p| p[0] == 0xAA).unwrap();
            let tail = &packets[states + 1..];
            assert_eq!(tail.len(), 2);
            assert_eq!(tail[1][0], 0x76);
            ServerMessage::decode(&tail[0]).unwrap()
        };
        assert!(matches!(cast(&game), ServerMessage::Cast(CastPacket::AtPoint {
            queued: false, unit_type: 0, unit_id: 11, skill: 36, level: 2, ..
        })));
        game.clients[2].adjacent_rooms.push(8);
        assert!(matches!(cast(&game), ServerMessage::Cast(CastPacket::OnUnit {
            queued: false, unit_type: 0, unit_id: 11, skill: 36, level: 2, target_type: 0, target_id: 12, ..
        })));
        area.st.combat.current_skill.remove(&0);
        let packets = transition::player_init(&game, Some(&area), &players, 0, 2);
        assert_eq!(packets[packets.len() - 2][0], 0xAA);
    }

    #[test]
    fn player_reveal_sends_queued_swap_hands_before_hover_for_each_observer() {
        let (mut game, mut area, players) = fixture();
        area.queue_message(0, QueuedMsg::SetSkill { left: true, skill: 0, owner: u32::MAX });
        area.queue_message(0, QueuedMsg::SetSkill { left: false, skill: 54, owner: 123 });
        area.queue_message(0, QueuedMsg::Health { unit_type: 0, guid: 11, hp128: 64 });
        game.clients[2].player_list.push(PlayerListEntry { guid: 11, relationship_flags: relation::HOSTILE, ..Default::default() });
        let recipients = transition::update_room_client_visibility_with_area(&mut game, Some(&area), &players, 0, Some(6), 7);
        assert_eq!(recipients, [1, 2]);
        for recipient in recipients {
            let packets = transition::player_init(&game, Some(&area), &players, 0, recipient);
            assert_eq!(game.clients[recipient].queue.chain().concat(), packets.concat());
            let states = packets.iter().position(|p| p[0] == 0xAA).unwrap();
            let tail = &packets[states + 1..];
            let opcodes: Vec<_> = tail.iter().map(|p| p[0]).collect();
            if recipient == 1 {
                assert_eq!(opcodes, [0x0D, 0x23, 0x23, 0x76]);
            } else {
                assert_eq!(opcodes, [0x0D, 0x23, 0x23, 0xAB, 0x76]);
            }
            assert_eq!(tail[1], set_skill_packet(0, 11, true, 0, u32::MAX));
            assert_eq!(tail[2], set_skill_packet(0, 11, false, 54, 123));
            assert_eq!(player_parts(&area.st, &game, recipient, &area.st.units[0]).queue, tail[1..tail.len() - 1]);
        }
    }
}
#[cfg(test)]
mod weapon_event_tests {
    use super::*;
    use crate::{
        egress::{frame::Client, vitals::PlayerVitals},
        monster::{
            live::{Area, PlayerSpec, SpawnSpec},
            live_tests::fixture_rules,
            states::StateRules,
        },
        path::{CollisionMap, RoomGrid},
    };

    const PLAYER: UnitId = 0;

    fn test_area(skills: Vec<SkillRow>) -> Area {
        let client = Client {
            guid: 11,
            char_name: b"Tester".to_vec(),
            unit: Some(PlayerVitals { position: (100, 100), ..PlayerVitals::default() }),
            room: Some(0),
            ..Client::default()
        };
        let game = Game { clients: vec![client], ..Game::default() };
        let spec = PlayerSpec {
            client: 0, strength: 100, dexterity: 100, armor_class: 0, tohit: 0, tohit_factor: 0,
            seed: (5, 0), vitality: 10, energy: 10, stats: &[],
        };
        let mut map = CollisionMap::default();
        map.add_room(RoomGrid::new(90, 90, 30, 30, false));
        map.adjacent = vec![vec![0]];
        let spawns = [SpawnSpec { guid: 1001, x: 110, y: 100, room: 0, seed: (1, 2), class: None, creation_level: None }];
        let mut area = Area::with_map(fixture_rules(), vec![], &game, &[spec], &spawns, Default::default(), map);
        let missile = MissileRow { vel: 16, range: 20, size: 1, sub_missile: [-1; 3], hit_sub_missile: [-1; 4], ..Default::default() };
        area.st.combat.rules = Some(CombatRules { missiles: vec![missile; 64], skills: std::sync::Arc::new(skills), ..Default::default() });
        area
    }

    fn weapon(guid: u32, types: &[i32], throwable: bool) -> Equipped {
        Equipped {
            guid,
            profile: WeaponProfile { types: types.to_vec(), throwable, stackable: throwable || guid == 2, missile_type: 1, ..Default::default() },
            stats: [(cstat::QUANTITY, 20)].into(),
            ..Default::default()
        }
    }

    fn missile_area(thrown: bool) -> Area {
        let mut area = test_area(vec![SkillRow::default(); 8]);
        let arms = if thrown {
            Arms { weapon: Some(weapon(1, &[], true)), weapon_anim_class: 9, ..Default::default() }
        } else {
            Arms { weapon: Some(weapon(1, &[ITYPE_BOW], false)), other: Some(weapon(2, &[], false)), weapon_anim_class: 1, ..Default::default() }
        };
        area.st.combat.arms.insert(PLAYER, arms);
        // Packed as stat ID over `skill << 6 | level`; the unit stat is the chance, layered by the low half.
        let (stat_id, param) = (195u32, (1u32 << 6) | 1);
        let packed = ((stat_id << 16) | param) as i32;
        area.st.units[0].set((param << 16) | stat_id, 100);
        area.st.combat.sorc.add_event(PLAYER, skill_sor::UnitEvent { kind: EVENT_DO_MISSILE_ATTACK, skill: packed, level: 0, func: 20, queue: 2, owner: packed });
        area
    }

    fn fired(area: &Area) -> usize {
        area.st.combat.sorc.log.iter()
            .filter(|e| matches!(e, skill_sor::SorcEvent::UnitEvent { kind: EVENT_DO_MISSILE_ATTACK, unit: PLAYER, func: 20, result: 1, .. }))
            .count()
    }

    fn attack(area: &mut Area, skill_id: i32, target: Option<UnitId>) {
        area.with_ctx(|ctx| {
            assert!(ctx.bow_attack_with(PLAYER, 1, skill_id));
            if target.is_none() {
                ctx.um(PLAYER).target = None;
                ctx.st.combat.sorc.cursor.insert(PLAYER, (110, 100));
            }
            ctx.player_mode_event(PLAYER, 1, 0);
            ctx.player_mode_event(PLAYER, 2, 0);
        });
    }

    #[test]
    fn weapon_launches_dispatch_the_missile_attack_event_once() {
        for thrown in [false, true] {
            for target in [Some(1), None] {
                let mut area = missile_area(thrown);
                attack(&mut area, if thrown { skill::THROW } else { skill::ATTACK }, target);
                assert_eq!(area.st.combat.flights.len(), 1, "thrown {thrown} target {target:?}");
                assert_eq!(fired(&area), 1, "thrown {thrown} target {target:?}");
                assert_eq!(area.st.units[0].target, target);
            }
        }
    }

    #[test]
    fn a_shot_that_launches_nothing_dispatches_no_event() {
        let mut area = missile_area(false);
        area.with_ctx(|ctx| {
            assert!(ctx.bow_attack_with(PLAYER, 1, skill::ATTACK));
            ctx.st.combat.arms.get_mut(&PLAYER).unwrap().other.as_mut().unwrap().stats.insert(cstat::QUANTITY, 0);
            ctx.player_mode_event(PLAYER, 1, 0);
        });
        assert!(area.st.combat.flights.is_empty());
        assert_eq!(fired(&area), 0);
    }

    #[test]
    fn a_cast_is_not_a_weapon_launch() {
        let mut area = missile_area(false);
        area.st.units[0].mode = pmode::CAST;
        assert!(!area.with_ctx(|ctx| ctx.releases_weapon_missile(PLAYER, 1)));
    }

    #[test]
    fn multi_projectile_volley_dispatches_event_per_created_missile() {
        const VOLLEY: i32 = 4;
        let mut area = missile_area(false);
        let rules = area.st.combat.rules.as_mut().unwrap();
        let skills = std::sync::Arc::make_mut(&mut rules.skills);
        skills[VOLLEY as usize] = SkillRow {
            anim: pmode::ATTACK1 as i32,
            srvstfunc: 0,
            srvdofunc: 8,
            srvmissile: [-1, 1, 1, -1],
            calc: [1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        // Bytecode at offset 1 pushes constant 3 for Multiple Shot missile count.
        rules.skill_code = vec![0, 7, 3, 0].into();
        area.st.combat.skill_levels.insert(PLAYER, [(VOLLEY, 1)].into());
        attack(&mut area, VOLLEY, Some(1));
        assert_eq!(area.st.combat.flights.len(), 3);
        assert_eq!(fired(&area), 3);
    }

    #[test]
    fn attack2_bow_skill_dispatches_missile_attack_event() {
        const BOW_A2: i32 = 5;
        let mut area = missile_area(false);
        let skills = std::sync::Arc::make_mut(&mut area.st.combat.rules.as_mut().unwrap().skills);
        skills[BOW_A2 as usize] = SkillRow {
            anim: pmode::ATTACK2 as i32,
            srvstfunc: 0,
            srvdofunc: 0,
            srvmissile: [1, -1, -1, -1],
            ..Default::default()
        };
        area.st.combat.skill_levels.insert(PLAYER, [(BOW_A2, 1)].into());
        area.with_ctx(|ctx| {
            assert!(ctx.bow_attack_with(PLAYER, 1, BOW_A2));
            assert_eq!(ctx.u(PLAYER).mode, pmode::ATTACK2);
            ctx.player_mode_event(PLAYER, 1, 0);
        });
        assert_eq!(area.st.combat.flights.len(), 1);
        assert_eq!(fired(&area), 1);
    }

    fn give_state(area: &mut Area, state: u32, stat: u32, value: i32) {
        let rules = StateRules { flags: vec![0; 256], ..Default::default() };
        let mut list = StatList::new(0, 0, UNIT_PLAYER, 1);
        list.state = state;
        list.set_stat(stat, value, 0);
        let states = &mut area.st.units[0].states;
        states.attach(list);
        states.set(&rules, state, true);
    }

    fn slow_row(state: i32) -> SkillRow {
        SkillRow { srvdofunc: 6, aurastat0: cstat::SKILL_HANDOFATHENA as i32, auratargetstate: state, ..Default::default() }
    }

    #[test]
    fn slow_missiles_state_comes_from_the_skill_table() {
        for (rows, held, slowed) in [
            (vec![SkillRow::default()], 87, false),
            (vec![slow_row(87)], 87, true),
            (vec![slow_row(200)], 87, false),
            (vec![slow_row(200)], 200, true),
            (vec![], 87, true),
        ] {
            let mut area = test_area(rows);
            give_state(&mut area, held, cstat::SKILL_HANDOFATHENA, 33);
            let found = area.with_ctx(|ctx| {
                let states = ctx.u(PLAYER).states.clone();
                ctx.slow_missiles_state(&states)
            });
            assert_eq!(found == Some(held), slowed, "state {held}");
        }
    }

    #[test]
    fn concentration_state_comes_from_the_skill_table() {
        let strike = |state| SkillRow { srvstfunc: 32, aurastate: state, ..Default::default() };
        for (rows, expected) in [
            (vec![SkillRow { srvstfunc: 39, aurastate: 15, ..Default::default() }], false),
            (vec![strike(15)], true),
            (vec![strike(200)], false),
            (vec![], true),
        ] {
            let mut area = test_area(rows);
            give_state(&mut area, STATE_CONCENTRATE, 0, 0);
            assert_eq!(area.with_ctx(|ctx| ctx.concentrating(PLAYER)), expected);
        }
    }

    #[test]
    fn passive_reaction_states_come_from_the_skill_table() {
        for (stat, vanilla) in [
            (hit::stat::PASSIVE_DODGE, STATE_DODGE),
            (hit::stat::PASSIVE_AVOID, STATE_AVOID),
            (hit::stat::PASSIVE_EVADE, STATE_EVADE),
        ] {
            let passive = |state| SkillRow { passivestate: state, passivestat: std::array::from_fn(|k| if k == 0 { stat as i32 } else { -1 }), ..Default::default() };
            for (rows, expected) in [
                (vec![SkillRow::default()], None),
                (vec![passive(vanilla)], Some(7)),
                (vec![passive(200)], None),
                (vec![], Some(7)),
            ] {
                let mut area = test_area(rows);
                give_state(&mut area, vanilla as u32, aura::MODIFIERLIST_SKILL, 7);
                assert_eq!(area.with_ctx(|ctx| ctx.passive_skill_for(PLAYER, stat, vanilla)), expected, "stat {stat}");
            }
        }
    }
}
